//! [neon] author: neon
//! Remote OTA Update Engine (`ce-ota`, `src/ota.rs`).
//!
//! Flash a laptop ONCE with a USB stick, then remotely push updates forever across 3 tiers:
//! 1. `CellApp`: Live hot-swap of apps & `.cell` packages via `cell.install` / `ce-scale` (zero reboot).
//! 2. `ShellFabric`: Atomic A/B symlink switch in `/opt/ce-os/slots/{a,b}` for OS Shell,
//!    Custom Skins, `ce-builder-kit` & `ce-gpu-fabric` + service reload (zero reboot).
//! 3. `FullOsLayer`: Full OS SquashFS / Kernel / `nvdriver`+`amdgpu` A/B slot staging with
//!    Ed25519 release signature verification + streaming SHA-256 digest check + GRUB next-boot pointer.
//!
//! LAN-First Peer Mirroring (`release-cache`):
//! - Before touching WAN, queries local cache and LAN peer mirrors (real HTTP/1.1 over TCP or
//!   shared cache directories) so 50 laptops on slow Nairobi Wi-Fi only fetch a release ONCE
//!   over WAN and mirror it over LAN with cryptographic SHA-256 verification.
//!
//! Automatic Rollback Watchdog (`WATCHDOG_DEADLINE_SECS = 120`):
//! - Marks every newly switched slot `pending`.
//! - Probes `ce-scale`, `ce-door`, and `ce-os-shell` post-boot.
//! - If all 3 confirm healthy within 120s -> promotes slot to `confirmed` (`last_known_good`).
//! - If health checks fail past 120s -> automatically reverts `/opt/ce-os/slots/current`
//!   symlink AND `/boot/grub/ce-ota-slot.env` back to `last_known_good` (Slot A)!

use crate::cap::{
    now_unix, verify_detached_signature, CapabilityToken, SovereignIdentity, SCOPE_OTA_APPLY,
    SCOPE_OTA_ROLLBACK,
};
use crate::install::sha256_file;
use anyhow::{anyhow, Context, Result};
use ed25519_dalek::{Signature, Signer, SigningKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

static OTA_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
static CACHE_ACTIVE_CONNS: AtomicUsize = AtomicUsize::new(0);
const MAX_CACHE_HTTP_CONNS: usize = 32;

fn atomic_write_durable_ota(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("ota");
    let seq = OTA_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{fname}.tmp.{}.{seq}", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    if let Ok(df) = File::open(parent) {
        let _ = df.sync_all();
    }
    Ok(())
}

fn read_monotonic_uptime_secs() -> Option<u64> {
    let raw = fs::read_to_string("/proc/uptime").ok()?;
    let first = raw.split_whitespace().next()?;
    let secs = first.parse::<f64>().ok()?;
    Some(secs.max(0.0) as u64)
}

fn read_kernel_boot_id() -> String {
    fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .ok()
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

pub const OTA_MANIFEST_SCHEMA: &str = "ce-ota-release/v1";
pub const WATCHDOG_DEADLINE_SECS: u64 = 120;

/// [neon] Canonical local build-server & sovereign capability packages bundled in `FullOsLayer`.
pub const FULL_OS_LAYER_TOOLCHAIN_PACKAGES: &[&str] = &[
    "rustc",
    "cargo",
    "gcc",
    "git",
    "pkg-config",
    "src-checkout",
    "ce-mount",
    "cell-build",
    "ui.window.open",
    "ai.llm.*",
    "bwrap",
];

pub fn full_os_layer_build_packages() -> Vec<String> {
    FULL_OS_LAYER_TOOLCHAIN_PACKAGES
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum OtaTier {
    /// Tier 1: Apps & `.cell` packages — live hot-swap via `cell.install` / `ce-scale`, zero reboot.
    CellApp,
    /// Tier 2: OS Shell, Custom Skins, `ce-builder-kit`, `ce-gpu-fabric` — atomic A/B symlink switch, zero reboot.
    ShellFabric,
    /// Tier 3: Full OS SquashFS / Kernel / `nvdriver`+`amdgpu` layers — A/B slot staging + GRUB env switch.
    FullOsLayer,
}

impl OtaTier {
    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cell-app" | "cell" | "app" => Ok(Self::CellApp),
            "shell-fabric" | "shell" | "skins" | "fabric" => Ok(Self::ShellFabric),
            "full-os-layer" | "os" | "kernel" | "squashfs" => Ok(Self::FullOsLayer),
            other => Err(anyhow!(
                "unknown OTA tier '{other}' (expected cell-app | shell-fabric | full-os-layer)"
            )),
        }
    }

    pub fn requires_reboot(self) -> bool {
        matches!(self, Self::FullOsLayer)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::CellApp => "Tier 1: Cell/App Live Hot-Swap (Zero Reboot)",
            Self::ShellFabric => "Tier 2: Shell/Skins/Builder/GPU-Fabric Atomic A/B (Zero Reboot)",
            Self::FullOsLayer => "Tier 3: Full OS SquashFS/Kernel/Drivers A/B Slot",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SlotId {
    A,
    B,
}

impl SlotId {
    pub fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::A => "a",
            Self::B => "b",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum SlotHealthState {
    Confirmed,
    Pending,
    RolledBack,
}

/// Per-channel anti-rollback high-water mark persisted in `slot-state.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ChannelHighWater {
    pub max_applied_version: String,
    pub max_published_at_unix: u64,
}

/// Persistent A/B slot state saved at `<root>/var/lib/ce-os/ota/slot-state.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OtaSlotState {
    pub active_slot: SlotId,
    pub last_known_good: SlotId,
    pub state: SlotHealthState,
    pub active_version: String,
    pub last_known_good_version: String,
    pub pending_tier: Option<OtaTier>,
    pub switched_at_unix: u64,
    pub deadline_secs: u64,
    pub rollback_count: u32,
    pub last_event: String,
    /// [neon] Global monotonic high-water applied version (backwards-compatible default).
    #[serde(default)]
    pub max_applied_version: String,
    /// [neon] Global monotonic high-water manifest `published_at_unix` timestamp.
    #[serde(default)]
    pub max_published_at_unix: u64,
    /// [neon] Per-channel (`shell-fabric`, `full-os-layer`, `cell-app:<component>`) anti-rollback high-water marks.
    #[serde(default)]
    pub channel_highwater: BTreeMap<String, ChannelHighWater>,
    /// [neon][CRIT-01] Kernel boot_id + monotonic `/proc/uptime` at slot switch (immune to CMOS 0271 clock jumps).
    #[serde(default)]
    pub switched_boot_id: String,
    #[serde(default)]
    pub switched_uptime_secs: Option<u64>,
}

impl Default for OtaSlotState {
    fn default() -> Self {
        Self {
            active_slot: SlotId::A,
            last_known_good: SlotId::A,
            state: SlotHealthState::Confirmed,
            active_version: "0.1.0-initial".to_string(),
            last_known_good_version: "0.1.0-initial".to_string(),
            pending_tier: None,
            switched_at_unix: now_unix(),
            deadline_secs: WATCHDOG_DEADLINE_SECS,
            rollback_count: 0,
            last_event: "initial-slot-a-confirmed".to_string(),
            max_applied_version: String::new(),
            max_published_at_unix: 0,
            channel_highwater: BTreeMap::new(),
            switched_boot_id: read_kernel_boot_id(),
            switched_uptime_secs: read_monotonic_uptime_secs(),
        }
    }
}

/// [neon] Strict SemVer `(major, minor, patch)` + optional prerelease precedence for anti-rollback enforcement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl Ord for ParsedSemVer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => std::cmp::Ordering::Equal,
                // Per SemVer 2.0.0: normal release > prerelease (e.g. 2.0.0 > 2.0.0-rc1)
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => {
                    for (pa, pb) in a.split('.').zip(b.split('.')) {
                        let ord = match (pa.parse::<u64>(), pb.parse::<u64>()) {
                            (Ok(na), Ok(nb)) => na.cmp(&nb),
                            (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                            (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                            (Err(_), Err(_)) => pa.cmp(pb),
                        };
                        if ord != std::cmp::Ordering::Equal {
                            return ord;
                        }
                    }
                    a.split('.').count().cmp(&b.split('.').count())
                }
            })
    }
}

impl PartialOrd for ParsedSemVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Parse a SemVer string (`major.minor.patch[-pre][+build]`, optional leading `v`). Fail-closed on invalid syntax.
pub fn parse_semver(raw: &str) -> Result<ParsedSemVer> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("empty OTA version string"));
    }
    let no_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    // Strip optional +build metadata (ignored for version precedence)
    let without_build = no_v.split('+').next().unwrap_or(no_v);
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) => (c, if p.is_empty() { None } else { Some(p.to_string()) }),
        None => (without_build, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return Err(anyhow!(
            "invalid SemVer version '{raw}' (expected major.minor.patch)"
        ));
    }
    let major = parts[0]
        .parse::<u64>()
        .with_context(|| format!("invalid major version in '{raw}'"))?;
    let minor = parts[1]
        .parse::<u64>()
        .with_context(|| format!("invalid minor version in '{raw}'"))?;
    let patch = if parts.len() == 3 {
        parts[2]
            .parse::<u64>()
            .with_context(|| format!("invalid patch version in '{raw}'"))?
    } else {
        0
    };
    Ok(ParsedSemVer {
        major,
        minor,
        patch,
        pre,
    })
}

/// Canonical anti-rollback channel key per OTA tier/component.
pub fn channel_key_for(tier: OtaTier, component: &str) -> String {
    match tier {
        OtaTier::CellApp => format!("cell-app:{component}"),
        OtaTier::ShellFabric => "shell-fabric".to_string(),
        OtaTier::FullOsLayer => "full-os-layer".to_string(),
    }
}

/// Cryptographically signed Ed25519 OTA release manifest.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OtaReleaseManifest {
    pub schema_version: String,
    pub release_id: String,
    pub version: String,
    pub tier: OtaTier,
    /// e.g. `ce.compute-market`, `ce-os-shell+skins+builder+gpu-fabric`, `ce-os-rootfs+kernel+nvdriver-amdgpu`.
    pub component: String,
    pub artifact_name: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub published_at_unix: u64,
    pub wan_url: String,
    /// Services to hot-reload for Tier 1 / Tier 2 zero-reboot updates.
    pub reload_services: Vec<String>,
    pub signer_pk_hex: String,
    pub signature_hex: String,
}

impl OtaReleaseManifest {
    /// Deterministic canonical SHA-256 payload covered by the Ed25519 release signature.
    pub fn canonical_digest(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b"ce-ota-release/v1\n");
        h.update(self.schema_version.as_bytes());
        h.update(b"\n");
        h.update(self.release_id.as_bytes());
        h.update(b"\n");
        h.update(self.version.as_bytes());
        h.update(b"\n");
        h.update(serde_json::to_string(&self.tier).unwrap_or_default().as_bytes());
        h.update(b"\n");
        h.update(self.component.as_bytes());
        h.update(b"\n");
        h.update(self.artifact_name.as_bytes());
        h.update(b"\n");
        h.update(self.sha256.to_ascii_lowercase().as_bytes());
        h.update(b"\n");
        h.update(self.size_bytes.to_be_bytes());
        h.update(self.published_at_unix.to_be_bytes());
        h.update(self.wan_url.as_bytes());
        h.update(b"\n");
        for svc in &self.reload_services {
            h.update(svc.as_bytes());
            h.update(b",");
        }
        h.update(b"\n");
        h.update(self.signer_pk_hex.as_bytes());
        h.finalize().into()
    }

    /// Create and sign an OTA release manifest directly from an artifact file on disk.
    pub fn sign_for_artifact(
        release_key: &SigningKey,
        tier: OtaTier,
        component: impl Into<String>,
        version: impl Into<String>,
        artifact_path: &Path,
        wan_url: impl Into<String>,
        reload_services: Vec<String>,
    ) -> Result<Self> {
        let (sha256, size_bytes) = sha256_file(artifact_path)?;
        let component = component.into();
        let version = version.into();
        let artifact_name = artifact_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("{component}-{version}.bin"));
        let release_id = format!("{component}@{version}");
        let signer_pk_hex = hex::encode(release_key.verifying_key().as_bytes());

        let mut m = Self {
            schema_version: OTA_MANIFEST_SCHEMA.to_string(),
            release_id,
            version,
            tier,
            component,
            artifact_name,
            sha256,
            size_bytes,
            published_at_unix: now_unix(),
            wan_url: wan_url.into(),
            reload_services,
            signer_pk_hex,
            signature_hex: String::new(),
        };
        let digest = m.canonical_digest();
        let sig: Signature = release_key.sign(&digest);
        m.signature_hex = hex::encode(sig.to_bytes());
        Ok(m)
    }

    /// Verify Ed25519 release signature against pinned trusted release signing public key(s).
    pub fn verify_signature(&self, trusted_release_pks_hex: &[String]) -> Result<()> {
        if self.schema_version != OTA_MANIFEST_SCHEMA {
            return Err(anyhow!(
                "unsupported OTA manifest schema '{}'",
                self.schema_version
            ));
        }
        if !trusted_release_pks_hex
            .iter()
            .any(|pk| pk.eq_ignore_ascii_case(&self.signer_pk_hex))
        {
            return Err(anyhow!(
                "untrusted OTA release signing key '{}'",
                self.signer_pk_hex
            ));
        }
        let digest = self.canonical_digest();
        verify_detached_signature(&self.signer_pk_hex, &digest, &self.signature_hex)
            .context("OTA release Ed25519 signature verification failed")?;
        Ok(())
    }
}

// ============================================================================
// LAN-First Peer Mirroring via `release-cache`
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum FetchSource {
    LocalCache,
    LanPeerHttp(String),
    LanPeerDir(PathBuf),
    WanOrigin(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CacheFetchResult {
    pub cached_path: PathBuf,
    pub sha256: String,
    pub size_bytes: u64,
    pub source: FetchSource,
    pub wan_bytes_downloaded: u64,
    pub lan_bytes_downloaded: u64,
}

/// Peer-first release cache resolver:
/// 1. Local `release-cache/<sha256>.bin`
/// 2. LAN HTTP peer mirrors (`http://<peer>/release-cache/<sha256>.bin`)
/// 3. LAN mounted/shared peer cache directories
/// 4. WAN origin (HTTP or local staging dir) -> verified & stored in local `release-cache`!
#[derive(Debug, Clone)]
pub struct LanReleaseCache {
    pub local_cache_dir: PathBuf,
    pub lan_http_peers: Vec<String>,
    pub lan_dir_peers: Vec<PathBuf>,
    pub wan_staging_dir: Option<PathBuf>,
}

impl LanReleaseCache {
    pub fn new(local_cache_dir: PathBuf) -> Self {
        Self {
            local_cache_dir,
            lan_http_peers: Vec::new(),
            lan_dir_peers: Vec::new(),
            wan_staging_dir: None,
        }
    }

    pub fn cache_path_for(&self, sha256: &str) -> PathBuf {
        self.local_cache_dir
            .join(format!("{}.bin", sha256.to_ascii_lowercase()))
    }

    /// Fetch artifact with strict LAN-first ordering and mandatory SHA-256 verification.
    pub fn fetch_verified(&self, manifest: &OtaReleaseManifest) -> Result<CacheFetchResult> {
        fs::create_dir_all(&self.local_cache_dir)?;
        let expected = manifest.sha256.to_ascii_lowercase();
        let dest = self.cache_path_for(&expected);

        // 1. Check local cache first
        if dest.exists() {
            if let Ok((sha, sz)) = sha256_file(&dest) {
                if sha == expected && (manifest.size_bytes == 0 || sz == manifest.size_bytes) {
                    return Ok(CacheFetchResult {
                        cached_path: dest,
                        sha256: sha,
                        size_bytes: sz,
                        source: FetchSource::LocalCache,
                        wan_bytes_downloaded: 0,
                        lan_bytes_downloaded: 0,
                    });
                }
            }
            // Corrupted local cache file — remove and re-fetch
            let _ = fs::remove_file(&dest);
        }

        // 2. Try LAN HTTP peer mirrors (so 50 laptops share 1 WAN download!)
        for peer in &self.lan_http_peers {
            let tmp = self.local_cache_dir.join(format!(".{expected}.lan.part"));
            if fetch_http_artifact(peer, &format!("/release-cache/{expected}.bin"), &tmp).is_ok() {
                if verify_and_commit_cached(&tmp, &dest, &expected, manifest.size_bytes).is_ok() {
                    let (_, sz) = sha256_file(&dest)?;
                    return Ok(CacheFetchResult {
                        cached_path: dest,
                        sha256: expected,
                        size_bytes: sz,
                        source: FetchSource::LanPeerHttp(peer.clone()),
                        wan_bytes_downloaded: 0,
                        lan_bytes_downloaded: sz,
                    });
                }
                let _ = fs::remove_file(&tmp);
            }
        }

        // 3. Try LAN shared/mounted peer directories
        for peer_dir in &self.lan_dir_peers {
            let candidate = peer_dir.join(format!("{expected}.bin"));
            if candidate.exists() {
                let tmp = self.local_cache_dir.join(format!(".{expected}.dir.part"));
                if fs::copy(&candidate, &tmp).is_ok()
                    && verify_and_commit_cached(&tmp, &dest, &expected, manifest.size_bytes).is_ok()
                {
                    let (_, sz) = sha256_file(&dest)?;
                    return Ok(CacheFetchResult {
                        cached_path: dest,
                        sha256: expected,
                        size_bytes: sz,
                        source: FetchSource::LanPeerDir(peer_dir.clone()),
                        wan_bytes_downloaded: 0,
                        lan_bytes_downloaded: sz,
                    });
                }
                let _ = fs::remove_file(&tmp);
            }
        }

        // 4. Fallback to WAN origin (HTTP host:port/path or local wan_staging_dir)
        if let Some(wan_dir) = &self.wan_staging_dir {
            let by_hash = wan_dir.join(format!("{expected}.bin"));
            let by_name = wan_dir.join(&manifest.artifact_name);
            let src = if by_hash.exists() {
                Some(by_hash)
            } else if by_name.exists() {
                Some(by_name)
            } else {
                None
            };
            if let Some(src_path) = src {
                let tmp = self.local_cache_dir.join(format!(".{expected}.wan.part"));
                fs::copy(&src_path, &tmp)?;
                verify_and_commit_cached(&tmp, &dest, &expected, manifest.size_bytes)
                    .context("WAN artifact failed SHA-256 verification (tampered bundle rejected)")?;
                let (_, sz) = sha256_file(&dest)?;
                return Ok(CacheFetchResult {
                    cached_path: dest,
                    sha256: expected,
                    size_bytes: sz,
                    source: FetchSource::WanOrigin(src_path.display().to_string()),
                    wan_bytes_downloaded: sz,
                    lan_bytes_downloaded: 0,
                });
            }
        }

        if let Some((host_port, req_path)) = parse_http_url(&manifest.wan_url) {
            let tmp = self.local_cache_dir.join(format!(".{expected}.wanhttp.part"));
            fetch_http_artifact(&host_port, &req_path, &tmp)?;
            verify_and_commit_cached(&tmp, &dest, &expected, manifest.size_bytes)
                .context("WAN HTTP artifact failed SHA-256 verification (tampered bundle rejected)")?;
            let (_, sz) = sha256_file(&dest)?;
            return Ok(CacheFetchResult {
                cached_path: dest,
                sha256: expected,
                size_bytes: sz,
                source: FetchSource::WanOrigin(manifest.wan_url.clone()),
                wan_bytes_downloaded: sz,
                lan_bytes_downloaded: 0,
            });
        }

        if manifest.wan_url.starts_with("https://") {
            let tmp = self.local_cache_dir.join(format!(".{expected}.wanhttps.part"));
            let limit = if manifest.size_bytes > 0 {
                manifest.size_bytes.saturating_add(4096).min(MAX_OTA_ARTIFACT_BYTES)
            } else {
                MAX_OTA_ARTIFACT_BYTES
            };
            fetch_https_artifact_bounded(&manifest.wan_url, &tmp, limit)?;
            verify_and_commit_cached(&tmp, &dest, &expected, manifest.size_bytes)
                .context("WAN HTTPS artifact failed SHA-256 verification (tampered bundle rejected)")?;
            let (_, sz) = sha256_file(&dest)?;
            return Ok(CacheFetchResult {
                cached_path: dest,
                sha256: expected,
                size_bytes: sz,
                source: FetchSource::WanOrigin(manifest.wan_url.clone()),
                wan_bytes_downloaded: sz,
                lan_bytes_downloaded: 0,
            });
        }

        Err(anyhow!(
            "release artifact '{}' (sha256={}) not found in local cache, LAN peers, or WAN origin",
            manifest.artifact_name,
            expected
        ))
    }
}

fn verify_and_commit_cached(
    tmp: &Path,
    dest: &Path,
    expected_sha: &str,
    expected_size: u64,
) -> Result<()> {
    let (actual_sha, actual_size) = sha256_file(tmp)?;
    if actual_sha != expected_sha {
        let _ = fs::remove_file(tmp);
        return Err(anyhow!(
            "SHA-256 mismatch: expected {expected_sha}, got {actual_sha}"
        ));
    }
    if expected_size > 0 && actual_size != expected_size {
        let _ = fs::remove_file(tmp);
        return Err(anyhow!(
            "size mismatch: expected {expected_size}, got {actual_size}"
        ));
    }
    fs::rename(tmp, dest)?;
    Ok(())
}

fn parse_http_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("http://")?;
    let (host_port, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if host_port.is_empty() {
        return None;
    }
    let hp = if host_port.contains(':') {
        host_port.to_string()
    } else {
        format!("{host_port}:80")
    };
    Some((hp, path.to_string()))
}

/// Pure-Rust minimal HTTP/1.1 GET client over `std::net::TcpStream` for LAN peer cache fetch.
/// [neon][HIGH-02] Strict 3s connect_timeout so offline LAN peers never stall for Linux's 127s TCP SYN retry!
pub fn fetch_http_artifact(host_port: &str, path: &str, dest: &Path) -> Result<()> {
    let mut last_err = anyhow!("could not resolve peer {host_port}");
    let mut connected: Option<TcpStream> = None;
    for addr in host_port
        .to_socket_addrs()
        .with_context(|| format!("failed to resolve peer {host_port}"))?
    {
        match TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
            Ok(s) => {
                connected = Some(s);
                break;
            }
            Err(e) => last_err = e.into(),
        }
    }
    let mut stream = connected.ok_or_else(|| last_err.context(format!("failed to connect to peer {host_port}")))?;
    let _ = stream.set_nonblocking(false);
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;

    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\nUser-Agent: ce-ota/0.1.0\r\n\r\n"
    );
    stream.write_all(req.as_bytes())?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader.read_line(&mut status_line)?;
    if !status_line.contains(" 200 ") {
        return Err(anyhow!("peer {host_port}{path} returned: {}", status_line.trim()));
    }

    // Consume headers until blank CRLF line
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
    }

    let mut out = File::create(dest)?;
    std::io::copy(&mut reader, &mut out)?;
    out.flush()?;
    Ok(())
}

/// Hard upper ceiling on a single downloaded OTA artifact (1 GiB).
pub const MAX_OTA_ARTIFACT_BYTES: u64 = 1024 * 1024 * 1024;

/// Bounded HTTPS (TLSv1.2+) artifact fetch via system `curl`, strictly bounded by `max_bytes`
/// (`--max-filesize` + `--proto-redir =https` + post-download size check) and verified by SHA-256.
pub fn fetch_https_artifact_bounded(url: &str, dest: &Path, max_bytes: u64) -> Result<()> {
    if !url.starts_with("https://") {
        return Err(anyhow!("refusing non-HTTPS WAN URL: {url}"));
    }
    let bounded = max_bytes.clamp(1, MAX_OTA_ARTIFACT_BYTES);
    let max_arg = bounded.to_string();
    let status = std::process::Command::new("curl")
        .args([
            "-fsSL",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--tlsv1.2",
            "--connect-timeout",
            "8",
            "--max-time",
            "180",
            "--max-filesize",
            &max_arg,
            "-A",
            "ce-ota/0.1.0",
            "-o",
        ])
        .arg(dest)
        .arg(url)
        .status()
        .context("failed to execute curl for HTTPS WAN OTA fetch")?;
    if !status.success() {
        let _ = fs::remove_file(dest);
        return Err(anyhow!("HTTPS fetch of {url} failed with {status}"));
    }
    let actual_len = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
    if actual_len > bounded {
        let _ = fs::remove_file(dest);
        return Err(anyhow!(
            "HTTPS fetch of {url} exceeded max size ({actual_len} > {bounded} bytes)"
        ));
    }
    Ok(())
}

/// Bounded HTTPS (TLSv1.2+) artifact fetch via system `curl`, strictly verified by SHA-256 by caller.
pub fn fetch_https_artifact(url: &str, dest: &Path) -> Result<()> {
    fetch_https_artifact_bounded(url, dest, MAX_OTA_ARTIFACT_BYTES)
}

/// CE-DISC-1 local-scope UDP multicast bus for emergent `ce://ota/cache` LAN peer discovery.
/// Cache HTTP servers bind ephemeral `0.0.0.0:0` ports and announce their LAN IP + port here.
pub const OTA_DISCOVERY_MCAST_GROUP: &str = "239.255.77.77";
pub const OTA_DISCOVERY_MCAST_PORT: u16 = 5359;
const OTA_DISCOVER_MAGIC: &[u8] = b"CE-OTA-DISCOVER/1";

/// Detect the host's primary outbound LAN IPv4 address via the kernel routing table (zero packets sent).
pub fn detect_lan_ipv4() -> String {
    for probe in ["192.168.0.1:53", "10.0.0.1:53", "192.0.2.1:53"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(probe).is_ok() {
                if let Ok(SocketAddr::V4(v4)) = sock.local_addr() {
                    let ip = *v4.ip();
                    if !ip.is_unspecified() && !ip.is_loopback() {
                        return ip.to_string();
                    }
                }
            }
        }
    }
    "127.0.0.1".to_string()
}

/// Strictly validate an `ip:port` or `host:port` string (blocks JSON blobs, URLs, whitespace, shell metachars).
pub fn parse_valid_host_port(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .strip_prefix("http://")
        .or_else(|| raw.trim().strip_prefix("https://"))
        .unwrap_or(raw.trim());
    let hp = trimmed.split('/').next().unwrap_or("");
    let (host, port_s) = hp.rsplit_once(':')?;
    if host.is_empty() || host.len() > 253 {
        return None;
    }
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return None;
    }
    let port: u16 = port_s.parse().ok()?;
    if port == 0 {
        return None;
    }
    Some(format!("{host}:{port}"))
}

/// Bind a UDP discovery responder for `ce-ota serve-cache` so LAN laptops emergently discover
/// this node's ephemeral HTTP release-cache port without any hardcoded HTTP port.
pub fn spawn_ota_cache_discovery_responder(
    cache_port: u16,
    advertise_ip: String,
    node_id: String,
    listen_addr: &str,
    stop: Arc<AtomicBool>,
) -> Result<(SocketAddr, std::thread::JoinHandle<()>)> {
    let parsed: SocketAddr = listen_addr
        .parse()
        .with_context(|| format!("invalid OTA discovery listen address '{listen_addr}'"))?;
    let sock = match parsed {
        SocketAddr::V4(v4) if v4.ip().is_multicast() => {
            let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, v4.port()))
                .with_context(|| format!("failed to bind UDP multicast port {}", v4.port()))?;
            let _ = s.join_multicast_v4(v4.ip(), &Ipv4Addr::UNSPECIFIED);
            s
        }
        other => UdpSocket::bind(other)
            .with_context(|| format!("failed to bind UDP discovery socket on {other}"))?,
    };
    sock.set_read_timeout(Some(Duration::from_millis(250)))?;
    let bound = sock.local_addr()?;

    let payload = serde_json::json!({
        "schema": "ce-ota-cache/v1",
        "capability": "ota.cache",
        "ce_uri": "ce://ota/cache",
        "node_id": node_id,
        "ip": advertise_ip,
        "port": cache_port,
    })
    .to_string();

    let handle = std::thread::spawn(move || {
        let mut buf = [0u8; 512];
        while !stop.load(Ordering::Relaxed) {
            match sock.recv_from(&mut buf) {
                Ok((n, peer)) => {
                    if n >= OTA_DISCOVER_MAGIC.len() && &buf[..OTA_DISCOVER_MAGIC.len()] == OTA_DISCOVER_MAGIC {
                        let _ = sock.send_to(payload.as_bytes(), peer);
                    }
                }
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(_) => break,
            }
        }
    });

    Ok((bound, handle))
}

/// Emergent LAN peer discovery for `ce://ota/cache`:
/// 1. Sends a `CE-OTA-DISCOVER/1` UDP probe to `probe_addr` (multicast or unicast) and collects replies.
/// 2. Scans `registry_dir/ota.cache*.cell.json` for local/synced capability announcements.
/// Returns strictly validated, deduplicated `host:port` endpoints (zero raw JSON / injection).
pub fn discover_lan_ota_cache_peers(
    registry_dir: &Path,
    probe_addr: &str,
    timeout: Duration,
    include_self_loopback: bool,
) -> Vec<String> {
    let mut found = std::collections::BTreeSet::new();

    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        let _ = sock.set_multicast_ttl_v4(1);
        let _ = sock.set_multicast_loop_v4(include_self_loopback);
        let _ = sock.set_read_timeout(Some(Duration::from_millis(120)));
        if sock.send_to(OTA_DISCOVER_MAGIC, probe_addr).is_ok() {
            let deadline = std::time::Instant::now() + timeout;
            let mut buf = [0u8; 1024];
            while std::time::Instant::now() < deadline {
                match sock.recv_from(&mut buf) {
                    Ok((n, src)) => {
                        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&buf[..n]) {
                            if v.get("schema").and_then(|s| s.as_str()) == Some("ce-ota-cache/v1") {
                                let port = v.get("port").and_then(|p| p.as_u64()).unwrap_or(0);
                                if port > 0 && port <= 65535 {
                                    let advertised_ip = v
                                        .get("ip")
                                        .and_then(|s| s.as_str())
                                        .and_then(|s| s.parse::<IpAddr>().ok())
                                        .filter(|ip| !ip.is_unspecified() && (!ip.is_loopback() || include_self_loopback))
                                        .unwrap_or_else(|| src.ip());
                                    if !advertised_ip.is_loopback() || include_self_loopback {
                                        if let Some(hp) = parse_valid_host_port(&format!("{advertised_ip}:{port}")) {
                                            found.insert(hp);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            || e.kind() == std::io::ErrorKind::TimedOut => {}
                    Err(_) => break,
                }
            }
        }
    }

    // Also scan local/synced cell-registry announcements (`ota.cache*.cell.json`)
    if let Ok(entries) = fs::read_dir(registry_dir) {
        for ent in entries.flatten() {
            let fname = ent.file_name().to_string_lossy().to_string();
            if !fname.starts_with("ota.cache") || !fname.ends_with(".json") {
                continue;
            }
            if let Ok(raw) = fs::read_to_string(ent.path()) {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                    if let Some(ep) = v.get("endpoint").and_then(|s| s.as_str()) {
                        if let Some(hp) = parse_valid_host_port(ep) {
                            let is_loop = hp.starts_with("127.") || hp.starts_with("localhost:");
                            if !is_loop || include_self_loopback {
                                found.insert(hp);
                            }
                        }
                    }
                }
            }
        }
    }

    found.into_iter().collect()
}

/// Built-in lightweight LAN `release-cache` HTTP peer mirror server (pure `std::net::TcpListener`).
/// Serves `GET /release-cache/<64-hex-sha256>.bin` directly from `cache_dir`.
///
/// [neon][RT-7] Immediately clears inherited `O_NONBLOCK` on every accepted `TcpStream` (critical on
/// macOS/BSD where accepted sockets inherit listener non-blocking mode) and sets sane 10s read/write
/// timeouts so concurrent 256 KiB+ LAN mirror transfers complete deterministically without `WouldBlock` drops.
pub fn serve_release_cache_http(
    listener: TcpListener,
    cache_dir: PathBuf,
    stop: Arc<AtomicBool>,
) -> Result<()> {
    listener.set_nonblocking(true)?;
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                let cur = CACHE_ACTIVE_CONNS.fetch_add(1, Ordering::AcqRel);
                if cur >= MAX_CACHE_HTTP_CONNS {
                    CACHE_ACTIVE_CONNS.fetch_sub(1, Ordering::AcqRel);
                    let _ = stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\n\r\n");
                    continue;
                }
                let dir = cache_dir.clone();
                std::thread::spawn(move || {
                    let _ = handle_cache_http_conn(&mut stream, &dir);
                    CACHE_ACTIVE_CONNS.fetch_sub(1, Ordering::AcqRel);
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                // [neon][CRIT-07] 1s idle sleep (CES-1 compliant <=1 wakeup/sec, eliminates thermal storm!)
                std::thread::sleep(Duration::from_secs(1));
            }
            Err(_) => break,
        }
    }
    Ok(())
}

fn handle_cache_http_conn(stream: &mut TcpStream, cache_dir: &Path) -> Result<()> {
    let _ = stream.set_nonblocking(false);
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut req_line = String::new();
    // [neon][HIGH-02] Bounded 4096-byte request-line read (stops OOM header bomb)
    let mut limited = reader.by_ref().take(4096);
    if limited.read_line(&mut req_line)? == 0 {
        return Ok(());
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 || parts[0] != "GET" {
        stream.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nConnection: close\r\n\r\n")?;
        return Ok(());
    }
    let path = parts[1];
    // Strict allowlist 1: `/release-cache/latest-manifest.json` (<= 64 KiB signed OTA manifest mirror)
    if path == "/release-cache/latest-manifest.json" {
        let file_path = cache_dir.join("latest-manifest.json");
        if let Ok(mut file) = File::open(&file_path) {
            let meta = file.metadata()?;
            if meta.is_file() && meta.len() > 0 && meta.len() <= 65_536 {
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    meta.len()
                );
                stream.write_all(hdr.as_bytes())?;
                let mut buf = [0u8; 16 * 1024];
                loop {
                    let n = file.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    stream.write_all(&buf[..n])?;
                }
                stream.flush()?;
                return Ok(());
            }
        }
        stream.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n")?;
        return Ok(());
    }
    // Strict allowlist 2: `/release-cache/<64 lowercase hex>.bin` (blocks path traversal completely)
    let valid_name = path
        .strip_prefix("/release-cache/")
        .and_then(|rest| rest.strip_suffix(".bin"))
        .filter(|h| h.len() == 64 && h.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));

    if let Some(hash) = valid_name {
        let file_path = cache_dir.join(format!("{hash}.bin"));
        if let Ok(mut file) = File::open(&file_path) {
            let meta = file.metadata()?;
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                meta.len()
            );
            stream.write_all(hdr.as_bytes())?;
            let mut buf = [0u8; 64 * 1024];
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                stream.write_all(&buf[..n])?;
            }
            stream.flush()?;
            return Ok(());
        }
    }
    stream.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n")?;
    Ok(())
}

// ============================================================================
// Core A/B Slot Manager & 3-Tier OTA Apply Engine
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OtaApplyReport {
    pub release_id: String,
    pub version: String,
    pub tier: OtaTier,
    pub target_slot: Option<SlotId>,
    pub requires_reboot: bool,
    pub fetch: CacheFetchResult,
    pub state: OtaSlotState,
    pub reload_actions: Vec<String>,
}

pub struct OtaEngine {
    pub root: PathBuf,
    pub cache: LanReleaseCache,
}

impl OtaEngine {
    pub fn new(root: PathBuf, cache: LanReleaseCache) -> Self {
        Self { root, cache }
    }

    pub fn state_path(&self) -> PathBuf {
        self.root.join("var/lib/ce-os/ota/slot-state.json")
    }

    pub fn grub_slot_env_path(&self) -> PathBuf {
        self.root.join("boot/grub/ce-ota-slot.env")
    }

    pub fn shell_slots_dir(&self) -> PathBuf {
        self.root.join("opt/ce-os/slots")
    }

    pub fn os_slots_dir(&self) -> PathBuf {
        self.root.join("opt/ce-os/os-slots")
    }

    pub fn cells_dir(&self) -> PathBuf {
        self.root.join("var/lib/ce-os/cells")
    }

    /// Initialize `/opt/ce-os/slots/{a,b}`, `current -> a`, and confirmed Slot A state.
    pub fn ensure_initialized(&self) -> Result<OtaSlotState> {
        let slots = self.shell_slots_dir();
        fs::create_dir_all(slots.join("a"))?;
        fs::create_dir_all(slots.join("b"))?;
        fs::create_dir_all(self.os_slots_dir().join("a"))?;
        fs::create_dir_all(self.os_slots_dir().join("b"))?;
        fs::create_dir_all(self.cells_dir())?;
        fs::create_dir_all(self.root.join("boot/grub"))?;

        let current_link = slots.join("current");
        if !current_link.exists() && fs::symlink_metadata(&current_link).is_err() {
            atomic_symlink(&current_link, Path::new("a"))?;
        }

        let sp = self.state_path();
        if sp.exists() {
            match fs::read_to_string(&sp).and_then(|raw| {
                serde_json::from_str::<OtaSlotState>(&raw)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
            }) {
                Ok(st) => Ok(st),
                Err(_) => {
                    // [neon][CRIT-08] Quarantine corrupted/truncated/non-UTF-8 slot-state.json & reconstruct from current symlink + grub env!
                    let qpath = sp.with_extension(format!("json.corrupt.{}", now_unix()));
                    let _ = fs::rename(&sp, &qpath);
                    let mut recovered = OtaSlotState::default();
                    if let Ok(target) = fs::read_link(&current_link) {
                        if target.to_string_lossy().trim() == "b" {
                            recovered.active_slot = SlotId::B;
                            recovered.last_known_good = SlotId::B;
                        }
                    }
                    if let Ok(env_raw) = fs::read_to_string(self.grub_slot_env_path()) {
                        for line in env_raw.lines() {
                            let l = line.trim();
                            if let Some(v) = l.strip_prefix("set ce_ota_slot=") {
                                recovered.active_slot = if v.trim() == "b" { SlotId::B } else { SlotId::A };
                            } else if let Some(v) = l.strip_prefix("set ce_ota_fallback=") {
                                recovered.last_known_good = if v.trim() == "b" { SlotId::B } else { SlotId::A };
                            } else if let Some(v) = l.strip_prefix("set ce_ota_version=") {
                                recovered.active_version = v.trim().trim_matches('"').to_string();
                                recovered.last_known_good_version = recovered.active_version.clone();
                            }
                        }
                    }
                    recovered.last_event = format!(
                        "recovered-from-corrupt-slot-state (quarantined={})",
                        qpath.file_name().and_then(|s| s.to_str()).unwrap_or("corrupt")
                    );
                    self.save_state(&recovered)?;
                    self.write_grub_slot_env(&recovered)?;
                    Ok(recovered)
                }
            }
        } else {
            let initial = OtaSlotState::default();
            self.save_state(&initial)?;
            self.write_grub_slot_env(&initial)?;
            Ok(initial)
        }
    }

    pub fn load_state(&self) -> Result<OtaSlotState> {
        self.ensure_initialized()
    }

    pub fn save_state(&self, state: &OtaSlotState) -> Result<()> {
        let sp = self.state_path();
        let raw = serde_json::to_string_pretty(state)?;
        atomic_write_durable_ota(&sp, raw.as_bytes())
    }

    pub fn write_grub_slot_env(&self, state: &OtaSlotState) -> Result<()> {
        let env_path = self.grub_slot_env_path();
        let state_str = match state.state {
            SlotHealthState::Confirmed => "confirmed",
            SlotHealthState::Pending => "pending",
            SlotHealthState::RolledBack => "rolled-back",
        };
        let body = format!(
            "# [neon] author: neon — ce-ota GRUB A/B boot slot state\n\
             set ce_ota_slot={}\n\
             set CE_OTA_ACTIVE_SLOT={}\n\
             set ce_ota_fallback={}\n\
             set ce_ota_state={}\n\
             set ce_ota_version=\"{}\"\n",
            state.active_slot.as_str(),
            state.active_slot.as_str(),
            state.last_known_good.as_str(),
            state_str,
            state.active_version
        );
        atomic_write_durable_ota(&env_path, body.as_bytes())
    }

    /// Apply a cryptographically signed OTA release after verifying:
    /// 1. Ed25519 release signature against `trusted_release_pks`
    /// 2. `ce-cap/v1` capability token (`ce.ota.apply`) against `trusted_device_roots`
    /// 3. Strict per-channel anti-rollback monotonicity (SemVer + `published_at_unix`, fail-closed!)
    /// 4. LAN-first fetch + streaming SHA-256 verification of the artifact
    /// 5. Atomic staging + symlink/GRUB switch matching the release's `OtaTier`
    pub fn apply_release(
        &self,
        manifest: &OtaReleaseManifest,
        trusted_release_pks: &[String],
        capability: &CapabilityToken,
        trusted_device_roots: &[String],
        target_node_id: &str,
    ) -> Result<OtaApplyReport> {
        self.apply_release_with_options(
            manifest,
            trusted_release_pks,
            capability,
            trusted_device_roots,
            target_node_id,
            false,
        )
    }

    /// [neon][RT-12] Apply a cryptographically signed OTA release with strict anti-rollback monotonicity.
    ///
    /// Rejects any manifest whose SemVer `(major, minor, patch)` OR `published_at_unix` is strictly
    /// older than the channel's persisted high-water mark, UNLESS `allow_rollback == true` AND the
    /// presented Ed25519 `ce-cap/v1` capability cryptographically grants `ce.ota.rollback` (or `ota:rollback`).
    pub fn apply_release_with_options(
        &self,
        manifest: &OtaReleaseManifest,
        trusted_release_pks: &[String],
        capability: &CapabilityToken,
        trusted_device_roots: &[String],
        target_node_id: &str,
        allow_rollback: bool,
    ) -> Result<OtaApplyReport> {
        let now = now_unix();

        // 1. Verify Ed25519 release signature
        manifest.verify_signature(trusted_release_pks)?;

        // 2. Verify device ce-cap/v1 capability
        capability
            .verify(trusted_device_roots, target_node_id, &[SCOPE_OTA_APPLY], now)
            .context("ce-cap/v1 capability rejected for OTA apply")?;

        // 3. [neon][RT-12] Strict anti-rollback monotonicity check (SemVer + published_at_unix)
        let mut state = self.ensure_initialized()?;
        let manifest_ver = parse_semver(&manifest.version)
            .with_context(|| format!("anti-rollback rejected unparseable manifest version '{}'", manifest.version))?;
        let ch_key = channel_key_for(manifest.tier, &manifest.component);

        let (hw_ver_str, hw_ver_parsed, hw_published_at): (Option<String>, Option<ParsedSemVer>, u64) =
            if let Some(hw) = state.channel_highwater.get(&ch_key) {
                let parsed = if hw.max_applied_version.is_empty() {
                    None
                } else {
                    parse_semver(&hw.max_applied_version).ok()
                };
                (
                    Some(hw.max_applied_version.clone()),
                    parsed,
                    hw.max_published_at_unix,
                )
            } else if matches!(manifest.tier, OtaTier::ShellFabric | OtaTier::FullOsLayer) {
                // Backwards-compatible fallback for pre-RT-12 slot-state.json files without channel_highwater
                let candidates = [
                    state.max_applied_version.as_str(),
                    state.active_version.as_str(),
                    state.last_known_good_version.as_str(),
                ];
                let mut best: Option<(String, ParsedSemVer)> = None;
                for c in candidates {
                    if let Ok(pv) = parse_semver(c) {
                        if best.as_ref().map(|(_, b)| pv > *b).unwrap_or(true) {
                            best = Some((c.to_string(), pv));
                        }
                    }
                }
                match best {
                    Some((s, pv)) => (Some(s), Some(pv), state.max_published_at_unix),
                    None => (None, None, state.max_published_at_unix),
                }
            } else {
                (None, None, 0)
            };

        let is_version_downgrade = hw_ver_parsed
            .as_ref()
            .map(|hw| manifest_ver < *hw)
            .unwrap_or(false);
        let is_timestamp_downgrade =
            hw_published_at > 0 && manifest.published_at_unix < hw_published_at;

        if is_version_downgrade || is_timestamp_downgrade {
            if !allow_rollback {
                return Err(anyhow!(
                    "OTA anti-rollback rejected downgrade replay on channel '{ch_key}': manifest version '{}' (published_at={}) < high-water version '{}' (published_at={}); pass --allow-rollback with ce.ota.rollback capability for emergency downgrade",
                    manifest.version,
                    manifest.published_at_unix,
                    hw_ver_str.as_deref().unwrap_or("none"),
                    hw_published_at
                ));
            }
            // Emergency rollback requires explicit Ed25519 ce-cap rollback scope!
            let has_rollback_cap = capability
                .verify(trusted_device_roots, target_node_id, &[SCOPE_OTA_ROLLBACK], now)
                .or_else(|_| {
                    capability.verify(trusted_device_roots, target_node_id, &["ota:rollback"], now)
                });
            has_rollback_cap.context(
                "OTA emergency --allow-rollback rejected: capability missing ce.ota.rollback / ota:rollback scope",
            )?;
        }

        // 4. LAN-first fetch & SHA-256 verification (tampered bundles rejected BEFORE touching slots)
        let fetch = self.cache.fetch_verified(manifest)?;

        // Helper closure to advance persisted monotonic high-water marks after staging succeeds
        let update_highwater = |st: &mut OtaSlotState| {
            let entry = st
                .channel_highwater
                .entry(ch_key.clone())
                .or_default();
            let should_advance_ch_ver = entry.max_applied_version.is_empty()
                || parse_semver(&entry.max_applied_version)
                    .map(|cur| manifest_ver > cur)
                    .unwrap_or(true);
            if should_advance_ch_ver {
                entry.max_applied_version = manifest.version.clone();
            }
            if manifest.published_at_unix > entry.max_published_at_unix {
                entry.max_published_at_unix = manifest.published_at_unix;
            }
            if matches!(manifest.tier, OtaTier::ShellFabric | OtaTier::FullOsLayer) {
                let should_advance_global = st.max_applied_version.is_empty()
                    || parse_semver(&st.max_applied_version)
                        .map(|cur| manifest_ver > cur)
                        .unwrap_or(true);
                if should_advance_global {
                    st.max_applied_version = manifest.version.clone();
                }
                if manifest.published_at_unix > st.max_published_at_unix {
                    st.max_published_at_unix = manifest.published_at_unix;
                }
            }
        };

        let mut reload_actions = Vec::new();
        let target_slot: Option<SlotId>;

        match manifest.tier {
            OtaTier::CellApp => {
                // Tier 1: Live hot-swap via cell.install / ce-scale (zero reboot)
                let cell_root = self.cells_dir().join(&manifest.component);
                let ver_dir = cell_root.join(&manifest.version);
                fs::create_dir_all(&ver_dir)?;
                fs::copy(&fetch.cached_path, ver_dir.join(&manifest.artifact_name))?;
                fs::write(
                    ver_dir.join("release-manifest.json"),
                    serde_json::to_string_pretty(manifest)?,
                )?;
                atomic_symlink(&cell_root.join("current"), Path::new(&manifest.version))?;
                reload_actions.push(format!(
                    "cell.install hot-swap {}@{} (zero reboot)",
                    manifest.component, manifest.version
                ));
                for svc in &manifest.reload_services {
                    reload_actions.push(format!("reload:{svc}"));
                }
                state.last_event = format!("cell-hotswap:{}@{}", manifest.component, manifest.version);
                update_highwater(&mut state);
                self.save_state(&state)?;
                target_slot = None;
            }
            OtaTier::ShellFabric => {
                // Tier 2: Atomic A/B symlink switch in /opt/ce-os/slots/{a,b} (zero reboot)
                // CRITICAL [R2-P0-01]: Stage & execute payload installer BEFORE flipping slots/current,
                // slot-state.json, channel_highwater, or ce-ota-slot.env so a failing installer NEVER poisons state!
                let next_slot = state.active_slot.other();
                let slot_dir = self.shell_slots_dir().join(next_slot.as_str());
                fs::create_dir_all(&slot_dir)?;
                let staged_artifact = slot_dir.join(&manifest.artifact_name);
                fs::copy(&fetch.cached_path, &staged_artifact)?;
                fs::write(
                    slot_dir.join("release-manifest.json"),
                    serde_json::to_string_pretty(manifest)?,
                )?;

                // Execute real tarball extraction & install BEFORE committing state or symlink
                let installed_actions = self.install_verified_ota_payload(
                    &staged_artifact,
                    &manifest.artifact_name,
                    &manifest.reload_services,
                )?;

                // Atomic POSIX symlink switch: /opt/ce-os/slots/current -> a|b
                atomic_symlink(
                    &self.shell_slots_dir().join("current"),
                    Path::new(next_slot.as_str()),
                )?;

                if state.state == SlotHealthState::Confirmed {
                    state.last_known_good = state.active_slot;
                    state.last_known_good_version = state.active_version.clone();
                }
                state.active_slot = next_slot;
                state.active_version = manifest.version.clone();
                state.state = SlotHealthState::Pending;
                state.pending_tier = Some(OtaTier::ShellFabric);
                state.switched_at_unix = now;
                state.switched_boot_id = read_kernel_boot_id();
                state.switched_uptime_secs = read_monotonic_uptime_secs();
                state.deadline_secs = WATCHDOG_DEADLINE_SECS;
                state.last_event = format!(
                    "shell-fabric-switched-to-slot-{}:{}",
                    next_slot.as_str(),
                    manifest.version
                );
                update_highwater(&mut state);
                self.save_state(&state)?;
                self.write_grub_slot_env(&state)?;

                reload_actions.extend(installed_actions);
                if reload_actions.is_empty() {
                    reload_actions.push("slot-switched:shell-fabric".to_string());
                }
                target_slot = Some(next_slot);
            }
            OtaTier::FullOsLayer => {
                // Tier 3: Full OS SquashFS / Kernel / nvdriver+amdgpu A/B slot staging
                let next_slot = state.active_slot.other();
                let os_slot_dir = self.os_slots_dir().join(next_slot.as_str());
                fs::create_dir_all(&os_slot_dir)?;
                let staged_artifact = os_slot_dir.join(&manifest.artifact_name);
                fs::copy(&fetch.cached_path, &staged_artifact)?;
                fs::write(
                    os_slot_dir.join("release-manifest.json"),
                    serde_json::to_string_pretty(manifest)?,
                )?;
                fs::write(
                    os_slot_dir.join("verified.sha256"),
                    format!("{}  {}\n", fetch.sha256, manifest.artifact_name),
                )?;
                let pkg_list = FULL_OS_LAYER_TOOLCHAIN_PACKAGES
                    .iter()
                    .map(|p| format!("\"{p}\""))
                    .collect::<Vec<_>>()
                    .join(", ");
                fs::write(
                    os_slot_dir.join("toolchain-packages.toml"),
                    format!(
                        "# [neon] author: neon — FullOsLayer local build-server toolchain manifest\n\
                         [full_os_layer]\n\
                         version = \"{}\"\n\
                         local_compile_install = true\n\
                         packages = [{}]\n",
                        manifest.version, pkg_list
                    ),
                )?;

                // Execute payload install / live squashfs staging BEFORE flipping symlink or state
                let installed_actions = self.install_verified_ota_payload(
                    &staged_artifact,
                    &manifest.artifact_name,
                    &manifest.reload_services,
                )?;
                reload_actions.extend(installed_actions);

                atomic_symlink(
                    &self.os_slots_dir().join("current"),
                    Path::new(next_slot.as_str()),
                )?;

                if state.state == SlotHealthState::Confirmed {
                    state.last_known_good = state.active_slot;
                    state.last_known_good_version = state.active_version.clone();
                }
                state.active_slot = next_slot;
                state.active_version = manifest.version.clone();
                state.state = SlotHealthState::Pending;
                state.pending_tier = Some(OtaTier::FullOsLayer);
                state.switched_at_unix = now;
                state.switched_boot_id = read_kernel_boot_id();
                state.switched_uptime_secs = read_monotonic_uptime_secs();
                state.deadline_secs = WATCHDOG_DEADLINE_SECS;
                state.last_event = format!(
                    "os-layer-staged-slot-{}:{} (pending-boot-confirm)",
                    next_slot.as_str(),
                    manifest.version
                );
                update_highwater(&mut state);
                self.save_state(&state)?;
                self.write_grub_slot_env(&state)?;

                reload_actions.push(format!(
                    "grub-next-boot slot={} fallback={} (120s watchdog armed)",
                    next_slot.as_str(),
                    state.last_known_good.as_str()
                ));
                target_slot = Some(next_slot);
            }
        }

        Ok(OtaApplyReport {
            release_id: manifest.release_id.clone(),
            version: manifest.version.clone(),
            tier: manifest.tier,
            target_slot,
            requires_reboot: manifest.tier.requires_reboot(),
            fetch,
            state,
            reload_actions,
        })
    }

    /// Real payload execution for verified OTA artifacts:
    /// - `.tar.gz`/`.tgz`: validates archive paths (blocks `..` & absolute paths), extracts into an atomic
    ///   staging dir, runs `observatory-desktop/install-observatory-desktop-ota.sh` (or `install.sh`),
    ///   and cleans up staging.
    /// - `.squashfs`: mirrors into writable `<root>/boot/ce-os/live/<artifact_name>` when present.
    /// - Live root (`/`): reloads systemd daemon & safe `ce-*` services in `reload_services`.
    fn install_verified_ota_payload(
        &self,
        artifact_path: &Path,
        artifact_name: &str,
        reload_services: &[String],
    ) -> Result<Vec<String>> {
        let mut actions = Vec::new();
        let is_live_root = self.root == Path::new("/");

        if artifact_name.ends_with(".tar.gz") || artifact_name.ends_with(".tgz") {
            let list_out = std::process::Command::new("tar")
                .args(["-tzf"])
                .arg(artifact_path)
                .output()
                .with_context(|| format!("failed to inspect tar archive {}", artifact_path.display()))?;
            if !list_out.status.success() {
                return Err(anyhow!(
                    "verified artifact {} is not a valid gzip tarball",
                    artifact_name
                ));
            }
            for entry in String::from_utf8_lossy(&list_out.stdout).lines() {
                let p = entry.trim();
                if p.is_empty() {
                    continue;
                }
                if p.starts_with('/')
                    || Path::new(p)
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::RootDir))
                {
                    return Err(anyhow!(
                        "refusing unsafe tar archive entry '{p}' in {artifact_name}"
                    ));
                }
            }

            let staging = self.root.join(format!(
                "var/lib/ce-os/ota/staging-{}-{}",
                now_unix(),
                std::process::id()
            ));
            fs::create_dir_all(&staging)?;
            let extract_res = std::process::Command::new("tar")
                .args(["-xzf"])
                .arg(artifact_path)
                .args(["-C"])
                .arg(&staging)
                .arg("--no-same-owner")
                .status();

            let run_result: Result<()> = (|| {
                let st = extract_res.context("failed to execute tar extraction")?;
                if !st.success() {
                    return Err(anyhow!("tar extraction failed for {artifact_name}: {st}"));
                }

                let ota_script = staging.join("observatory-desktop/install-observatory-desktop-ota.sh");
                let generic_script = staging.join("install.sh");
                let chosen = if ota_script.is_file() {
                    Some(("observatory-desktop-ota", ota_script))
                } else if generic_script.is_file() {
                    Some(("bundle-install", generic_script))
                } else {
                    None
                };

                if let Some((tag, script)) = chosen {
                    let mut cmd = std::process::Command::new("bash");
                    cmd.arg(&script);
                    if !is_live_root {
                        cmd.arg("--root").arg(&self.root);
                    }
                    let st = cmd
                        .status()
                        .with_context(|| format!("failed to execute {}", script.display()))?;
                    if !st.success() {
                        return Err(anyhow!(
                            "OTA installer script {} failed with {st}",
                            script.display()
                        ));
                    }
                    actions.push(format!("extracted-and-installed:{tag}"));
                } else {
                    actions.push(format!("extracted-verified-tarball:{artifact_name}"));
                }
                Ok(())
            })();

            let _ = fs::remove_dir_all(&staging);
            run_result?;
        } else if artifact_name.ends_with(".squashfs") {
            // Mirror verified SquashFS into live boot directories (/live and /boot/ce-os/live) when present
            for rel in ["live", "boot/ce-os/live"] {
                let live_dir = self.root.join(rel);
                if live_dir.is_dir() {
                    let tmp = live_dir.join(format!(".{artifact_name}.tmp.{}", std::process::id()));
                    let dst = live_dir.join(artifact_name);
                    fs::copy(artifact_path, &tmp)?;
                    fs::rename(&tmp, &dst)?;
                    actions.push(format!("staged-live-squashfs:{}", dst.display()));
                }
            }
        }

        if is_live_root {
            let _ = std::process::Command::new("systemctl")
                .arg("daemon-reload")
                .status();
            for svc in reload_services {
                let valid = !svc.is_empty()
                    && svc.starts_with("ce-")
                    && svc
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@'));
                if valid {
                    let st = std::process::Command::new("systemctl")
                        .args(["reload-or-restart", svc])
                        .status();
                    match st {
                        Ok(s) if s.success() => actions.push(format!("reloaded:{svc}")),
                        Ok(s) => actions.push(format!("reload-nonzero:{svc}:{s}")),
                        Err(_) => actions.push(format!("reload-skipped-no-systemd:{svc}")),
                    }
                }
            }
        } else {
            for svc in reload_services {
                actions.push(format!("queued-reload:{svc}"));
            }
        }

        Ok(actions)
    }

    /// Perform immediate atomic rollback to `last_known_good` (updates symlink + GRUB env + state).
    pub fn rollback_to_last_known_good(&self, reason: &str) -> Result<OtaSlotState> {
        let mut state = self.ensure_initialized()?;
        let lkg = state.last_known_good;
        atomic_symlink(
            &self.shell_slots_dir().join("current"),
            Path::new(lkg.as_str()),
        )?;

        state.active_slot = lkg;
        state.active_version = state.last_known_good_version.clone();
        state.state = SlotHealthState::RolledBack;
        state.pending_tier = None;
        state.rollback_count = state.rollback_count.saturating_add(1);
        state.last_event = format!("rollback-to-slot-{}: {}", lkg.as_str(), reason);

        self.save_state(&state)?;
        self.write_grub_slot_env(&state)?;
        Ok(state)
    }

    /// Capability-gated explicit rollback command.
    pub fn authorized_rollback(
        &self,
        capability: &CapabilityToken,
        trusted_device_roots: &[String],
        target_node_id: &str,
        reason: &str,
    ) -> Result<OtaSlotState> {
        capability
            .verify(
                trusted_device_roots,
                target_node_id,
                &[SCOPE_OTA_ROLLBACK],
                now_unix(),
            )
            .context("ce-cap/v1 capability rejected for OTA rollback")?;
        self.rollback_to_last_known_good(reason)
    }
}

/// POSIX atomic symlink switch (`ln -s <target> .tmp` then `rename` over `<link>`).
pub fn atomic_symlink(link_path: &Path, target: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        if let Some(parent) = link_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = link_path.with_file_name(format!(
            ".{}.swap",
            link_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "current".to_string())
        ));
        let _ = fs::remove_file(&tmp);
        symlink(target, &tmp)?;
        fs::rename(&tmp, link_path)?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::write(link_path, target.to_string_lossy().as_bytes())?;
        Ok(())
    }
}

// ============================================================================
// Automatic Rollback Watchdog (120s health confirmation window)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HealthSnapshot {
    pub ce_scale_healthy: bool,
    pub ce_door_healthy: bool,
    pub ce_os_shell_healthy: bool,
}

impl HealthSnapshot {
    pub fn all_healthy(&self) -> bool {
        self.ce_scale_healthy && self.ce_door_healthy && self.ce_os_shell_healthy
    }

    pub fn failing_services(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if !self.ce_scale_healthy {
            v.push("ce-scale");
        }
        if !self.ce_door_healthy {
            v.push("ce-door");
        }
        if !self.ce_os_shell_healthy {
            v.push("ce-os-shell");
        }
        v
    }
}

pub trait HealthProbe {
    fn check(&self) -> HealthSnapshot;
}

/// Live OS health probe checking systemd unit status / marker health files under `<root>`.
pub struct LiveSystemHealthProbe {
    pub root: PathBuf,
}

impl HealthProbe for LiveSystemHealthProbe {
    fn check(&self) -> HealthSnapshot {
        let probe_any = |names: &[&str]| -> bool {
            for name in names {
                let marker = self.root.join("run/ce-os/health").join(format!("{name}.ok"));
                if marker.exists() {
                    return true;
                }
                #[cfg(target_os = "linux")]
                {
                    if self.root == Path::new("/") {
                        if let Ok(st) = std::process::Command::new("systemctl")
                            .args(["is-active", "--quiet", &format!("{name}.service")])
                            .status()
                        {
                            if st.success() {
                                return true;
                            }
                        }
                    }
                }
            }
            false
        };
        // [neon][CRIT-08] Match real installed unit names (ce-scale/ce-scale-worker, ce-door/ce-sovereign-controller/ce-market, ce-os-shell/lightdm/greetd)
        HealthSnapshot {
            ce_scale_healthy: probe_any(&["ce-scale", "ce-scale-worker", "ce-mesh-autojoin"]),
            ce_door_healthy: probe_any(&["ce-door", "ce-sovereign-controller", "ce-market"]),
            ce_os_shell_healthy: probe_any(&["ce-os-shell", "lightdm", "greetd"]),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum WatchdogVerdict {
    AlreadyConfirmed,
    ConfirmedNewSlot,
    WaitingWithinDeadline,
    RolledBackToLastKnownGood,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchdogReport {
    pub verdict: WatchdogVerdict,
    pub elapsed_secs: u64,
    pub deadline_secs: u64,
    pub health: HealthSnapshot,
    pub state: OtaSlotState,
}

/// Evaluate the post-boot 120s watchdog against `now_ts` and `probe`.
/// - Pending + all 3 services healthy -> commits slot (`Confirmed`, updates `last_known_good`).
/// - Pending + unhealthy + `elapsed < deadline` -> `WaitingWithinDeadline`.
/// - Pending + unhealthy + `elapsed >= deadline` -> AUTOMATIC ROLLBACK to `last_known_good`!
pub fn evaluate_watchdog(
    engine: &OtaEngine,
    probe: &dyn HealthProbe,
    now_ts: u64,
) -> Result<WatchdogReport> {
    let mut state = engine.load_state()?;
    let health = probe.check();

    if state.state != SlotHealthState::Pending {
        return Ok(WatchdogReport {
            verdict: WatchdogVerdict::AlreadyConfirmed,
            elapsed_secs: 0,
            deadline_secs: state.deadline_secs,
            health,
            state,
        });
    }

    // [neon][CRIT-01][BLOCKER-OS-3] ALWAYS prefer monotonic `/proc/uptime` when available on Linux!
    // Never gate on wall_delta > 86400 — even a +5h (+18000s) NTP step after ce-clock-heal must NEVER falsely roll back.
    let elapsed = compute_watchdog_elapsed(
        &state,
        now_ts,
        read_monotonic_uptime_secs(),
        &read_kernel_boot_id(),
    );
    let deadline = if state.deadline_secs == 0 {
        WATCHDOG_DEADLINE_SECS
    } else {
        state.deadline_secs
    };

    if health.all_healthy() {
        state.state = SlotHealthState::Confirmed;
        state.last_known_good = state.active_slot;
        state.last_known_good_version = state.active_version.clone();
        state.pending_tier = None;
        state.last_event = format!(
            "slot-{}-confirmed-healthy-in-{}s",
            state.active_slot.as_str(),
            elapsed
        );
        engine.save_state(&state)?;
        engine.write_grub_slot_env(&state)?;
        return Ok(WatchdogReport {
            verdict: WatchdogVerdict::ConfirmedNewSlot,
            elapsed_secs: elapsed,
            deadline_secs: deadline,
            health,
            state,
        });
    }

    if elapsed >= deadline {
        let failing = health.failing_services().join(",");
        let reason = format!(
            "health check failed past {}s deadline (unhealthy: {})",
            deadline, failing
        );
        let rolled = engine.rollback_to_last_known_good(&reason)?;
        return Ok(WatchdogReport {
            verdict: WatchdogVerdict::RolledBackToLastKnownGood,
            elapsed_secs: elapsed,
            deadline_secs: deadline,
            health,
            state: rolled,
        });
    }

    Ok(WatchdogReport {
        verdict: WatchdogVerdict::WaitingWithinDeadline,
        elapsed_secs: elapsed,
        deadline_secs: deadline,
        health,
        state,
    })
}

/// Evaluate watchdog with explicit uptime/boot_id (used by tests & deterministic simulation).
pub fn evaluate_watchdog_with_clock(
    engine: &OtaEngine,
    probe: &dyn HealthProbe,
    now_ts: u64,
    current_uptime: Option<u64>,
    current_boot_id: &str,
) -> Result<WatchdogReport> {
    let mut state = engine.load_state()?;
    let health = probe.check();

    if state.state != SlotHealthState::Pending {
        return Ok(WatchdogReport {
            verdict: WatchdogVerdict::AlreadyConfirmed,
            elapsed_secs: 0,
            deadline_secs: state.deadline_secs,
            health,
            state,
        });
    }

    let elapsed = compute_watchdog_elapsed(&state, now_ts, current_uptime, current_boot_id);
    let deadline = if state.deadline_secs == 0 {
        WATCHDOG_DEADLINE_SECS
    } else {
        state.deadline_secs
    };

    if health.all_healthy() {
        state.state = SlotHealthState::Confirmed;
        state.last_known_good = state.active_slot;
        state.last_known_good_version = state.active_version.clone();
        state.pending_tier = None;
        state.last_event = format!(
            "slot-{}-confirmed-healthy-in-{}s",
            state.active_slot.as_str(),
            elapsed
        );
        engine.save_state(&state)?;
        engine.write_grub_slot_env(&state)?;
        return Ok(WatchdogReport {
            verdict: WatchdogVerdict::ConfirmedNewSlot,
            elapsed_secs: elapsed,
            deadline_secs: deadline,
            health,
            state,
        });
    }

    if elapsed >= deadline {
        let failing = health.failing_services().join(",");
        let reason = format!(
            "health check failed past {}s deadline (unhealthy: {})",
            deadline, failing
        );
        let rolled = engine.rollback_to_last_known_good(&reason)?;
        return Ok(WatchdogReport {
            verdict: WatchdogVerdict::RolledBackToLastKnownGood,
            elapsed_secs: elapsed,
            deadline_secs: deadline,
            health,
            state: rolled,
        });
    }

    Ok(WatchdogReport {
        verdict: WatchdogVerdict::WaitingWithinDeadline,
        elapsed_secs: elapsed,
        deadline_secs: deadline,
        health,
        state,
    })
}

/// Compute watchdog elapsed seconds: ALWAYS prefers monotonic `/proc/uptime` when available,
/// falling back to wall-clock `now_ts.saturating_sub(switched_at_unix)` ONLY when `/proc/uptime`
/// is unavailable. Immune to +5h NTP jumps, +26y CMOS heals, and -55y CMOS resets!
pub fn compute_watchdog_elapsed(
    state: &OtaSlotState,
    now_ts: u64,
    current_uptime: Option<u64>,
    current_boot_id: &str,
) -> u64 {
    if let Some(up) = current_uptime {
        if !state.switched_boot_id.is_empty() && state.switched_boot_id == current_boot_id {
            if let Some(sw_up) = state.switched_uptime_secs {
                return up.saturating_sub(sw_up);
            }
        }
        return up;
    }
    now_ts.saturating_sub(state.switched_at_unix)
}

fn decode_pem_base64(input: &str) -> Result<Vec<u8>> {
    let mut vals = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => 64,
            _ => return Err(anyhow!("invalid base64 character in PEM key")),
        };
        vals.push(v);
    }
    if vals.is_empty() || vals.len() % 4 != 0 {
        return Err(anyhow!("invalid base64 length in PEM key"));
    }
    let mut out = Vec::with_capacity((vals.len() / 4) * 3);
    for chunk in vals.chunks_exact(4) {
        let (a, b, c, d) = (chunk[0], chunk[1], chunk[2], chunk[3]);
        if a == 64 || b == 64 {
            return Err(anyhow!("invalid base64 padding in PEM key"));
        }
        out.push((a << 2) | (b >> 4));
        if c != 64 {
            out.push((b << 4) | (c >> 2));
            if d != 64 {
                out.push((c << 6) | d);
            }
        } else if d != 64 {
            return Err(anyhow!("malformed base64 padding in PEM key"));
        }
    }
    Ok(out)
}

/// Strictly parse an RFC 8410 Ed25519 PKCS#8 DER private key (v1 48-byte or v2 83/85-byte).
/// Rejects RSA, ECDSA, and any non-Ed25519 OID (`1.3.101.112` = `06 03 2b 65 70`) without shelling out.
fn parse_ed25519_pkcs8_der(der: &[u8]) -> Result<[u8; 32]> {
    // RFC 8410 PKCS#8 v1 (48 bytes):
    // 30 2e 02 01 00 30 05 06 03 2b 65 70 04 22 04 20 <32-byte-seed>
    const V1_PREFIX: [u8; 16] = [
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ];
    // RFC 8410 PKCS#8 v2 (with public key attribute, 83 or 85 bytes):
    // 30 (51|53) 02 01 01 30 05 06 03 2b 65 70 04 22 04 20 <32-byte-seed> ...
    const V2_OID_AND_SEED_HDR: [u8; 14] = [
        0x02, 0x01, 0x01, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
    ];

    if der.len() == 48 && der.starts_with(&V1_PREFIX) {
        let mut seed = [0u8; 32];
        seed.copy_from_slice(&der[16..48]);
        return Ok(seed);
    }
    if (der.len() == 83 || der.len() == 85)
        && der[0] == 0x30
        && (der[1] as usize) + 2 == der.len()
        && der[2..16] == V2_OID_AND_SEED_HDR
    {
        let mut seed = [0u8; 32];
        seed.copy_from_slice(&der[16..48]);
        return Ok(seed);
    }
    Err(anyhow!(
        "not a valid RFC 8410 Ed25519 PKCS#8 private key (len={}, expected Ed25519 OID 1.3.101.112)",
        der.len()
    ))
}

/// Helper to load a hex or strict RFC 8410 PKCS#8 PEM Ed25519 signing key file (compatible with `sovereign.key`).
pub fn load_signing_key_file(path: &Path) -> Result<SigningKey> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read Ed25519 key {}", path.display()))?;
    let trimmed = raw.trim();
    if let Ok(bytes) = hex::decode(trimmed) {
        if let Ok(arr) = <[u8; 32]>::try_from(bytes.as_slice()) {
            return Ok(SigningKey::from_bytes(&arr));
        }
    }
    if trimmed.contains("-----BEGIN PRIVATE KEY-----") && trimmed.contains("-----END PRIVATE KEY-----") {
        let body: String = trimmed
            .lines()
            .filter(|l| !l.trim().starts_with("-----"))
            .collect();
        let der = decode_pem_base64(&body)
            .with_context(|| format!("invalid PEM base64 in {}", path.display()))?;
        let seed = parse_ed25519_pkcs8_der(&der)
            .with_context(|| format!("rejected non-Ed25519 PEM key in {}", path.display()))?;
        return Ok(SigningKey::from_bytes(&seed));
    }
    Err(anyhow!(
        "expected 32-byte hex or RFC 8410 Ed25519 PKCS#8 PEM signing key in {}",
        path.display()
    ))
}

/// Idempotently ensure `<identity_dir>` contains a valid sovereign Ed25519 keypair + `node-id`
/// + `root-install.cap.json` (`ce.ota.apply`/`ce.ota.rollback`) so newly onboarded laptops can
/// run unattended signed OTA pulls without bypassing Ed25519 release-signer verification.
/// If `sovereign.key` is corrupt, quarantines it and atomically persists a fresh keypair (`0600`)
/// before minting `sovereign.pub` and `root-install.cap.json`.
pub fn bootstrap_device_ota_cap(identity_dir: &Path) -> Result<crate::cap::SovereignPublicIdentity> {
    fs::create_dir_all(identity_dir)?;
    let key_path = identity_dir.join("sovereign.key");
    let pub_path = identity_dir.join("sovereign.pub");
    let id_path = identity_dir.join("node-id");
    let cap_path = identity_dir.join("root-install.cap.json");

    let mut rotated_key = false;
    let mut id = if key_path.is_file() {
        match load_signing_key_file(&key_path) {
            Ok(sk) => SovereignIdentity::from_signing_key(sk),
            Err(_) => {
                let quarantine = identity_dir.join(format!("sovereign.key.corrupt.{}", now_unix()));
                let _ = fs::rename(&key_path, &quarantine);
                rotated_key = true;
                SovereignIdentity::generate()
            }
        }
    } else {
        rotated_key = true;
        SovereignIdentity::generate()
    };

    // Preserve any existing node-id written by ce-mesh-autojoin if non-empty
    if let Ok(existing_id) = fs::read_to_string(&id_path) {
        let trimmed = existing_id.trim();
        if !trimmed.is_empty() {
            id.node_id = trimmed.to_string();
        }
    }

    if rotated_key || !key_path.is_file() || !pub_path.is_file() || !id_path.is_file() {
        id.write_to_dir(identity_dir)
            .map_err(|e| anyhow!("failed to persist sovereign identity: {e}"))?;
    } else {
        // Ensure sovereign.pub matches the signing key used to mint the cap
        let existing_pub = fs::read_to_string(&pub_path).unwrap_or_default();
        if existing_pub.trim() != id.public_key_hex {
            atomic_write_durable_ota(&pub_path, format!("{}\n", id.public_key_hex).as_bytes())?;
        }
    }

    let need_cap = match fs::read_to_string(&cap_path)
        .ok()
        .and_then(|s| serde_json::from_str::<CapabilityToken>(&s).ok())
    {
        Some(tok) => {
            tok.verify(
                &[id.public_key_hex.clone()],
                &id.node_id,
                &[SCOPE_OTA_APPLY],
                now_unix(),
            )
            .is_err()
        }
        None => true,
    };

    if need_cap {
        let cap = id.mint_install_capability(10 * 365 * 86_400);
        let json = serde_json::to_string_pretty(&cap)?;
        atomic_write_durable_ota(&cap_path, json.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&cap_path, fs::Permissions::from_mode(0o600));
        }
    }

    Ok(id.public_identity())
}

/// Convenience helper for `install.rs` to bootstrap OTA slot A & systemd units in a target rootfs.
pub fn bootstrap_ota_in_rootfs(target_root: &Path) -> Result<()> {
    let cache = LanReleaseCache::new(target_root.join("var/cache/ce-os/release-cache"));
    let engine = OtaEngine::new(target_root.to_path_buf(), cache);
    let _ = engine.ensure_initialized()?;

    let sys_dir = target_root.join("etc/systemd/system");
    let wants_dir = sys_dir.join("multi-user.target.wants");
    let graphical_wants_dir = sys_dir.join("graphical.target.wants");
    let timers_dir = sys_dir.join("timers.target.wants");
    let bin_dir = target_root.join("usr/local/bin");
    let ota_etc_dir = target_root.join("etc/ce-os/ota");
    fs::create_dir_all(&wants_dir)?;
    fs::create_dir_all(&graphical_wants_dir)?;
    fs::create_dir_all(&timers_dir)?;
    fs::create_dir_all(&bin_dir)?;
    fs::create_dir_all(&ota_etc_dir)?;

    fs::write(
        sys_dir.join("ce-ota.service"),
        include_str!("../../ota/ce-ota.service"),
    )?;
    fs::write(
        sys_dir.join("ce-ota.timer"),
        include_str!("../../ota/ce-ota.timer"),
    )?;
    fs::write(
        sys_dir.join("ce-ota-watchdog.service"),
        include_str!("../../ota/ce-ota-watchdog.service"),
    )?;
    fs::write(
        sys_dir.join("ce-ota-cache.service"),
        include_str!("../../ota/ce-ota-cache.service"),
    )?;
    fs::write(
        sys_dir.join("ce-build-node.service"),
        include_str!("../../ota/ce-build-node.service"),
    )?;
    fs::write(
        sys_dir.join("ce-desktop-always.service"),
        include_str!("../../zero-touch/ce-desktop-always.service"),
    )?;
    fs::write(
        sys_dir.join("ce-wifi-roam.service"),
        include_str!("../../zero-touch/ce-wifi-roam.service"),
    )?;
    fs::write(
        sys_dir.join("ce-wifi-roam.timer"),
        include_str!("../../zero-touch/ce-wifi-roam.timer"),
    )?;

    let ota_sync_path = bin_dir.join("ce-ota-sync");
    fs::write(&ota_sync_path, include_str!("../../ota/ce-ota-sync.sh"))?;
    let desktop_always_path = bin_dir.join("ce-desktop-always");
    fs::write(
        &desktop_always_path,
        include_str!("../../zero-touch/ce-desktop-always.sh"),
    )?;
    let wifi_roam_path = bin_dir.join("ce-wifi-roam");
    fs::write(&wifi_roam_path, include_str!("../../zero-touch/ce-wifi-roam.sh"))?;

    let channels_conf = ota_etc_dir.join("channels.conf");
    if !channels_conf.exists() {
        fs::write(
            &channels_conf,
            "# ce-os Hybrid Cloud + 10 Designated Seed Laptops + Opportunistic LAN OTA config\n\
             # Cache peers are discovered emergently via ce://ota/cache (UDP multicast + cell.registry) — zero hardcoded HTTP ports.\n\
             MANIFEST_URLS=https://github.com/Leif-Rydenfalk/ce-os-linux/releases/download/ota-latest/latest-manifest.json https://ce-net.com/ota/latest-manifest.json\n\
             CE_OTA_SEED_COUNT=10\n",
        )?;
    }
    let seed_conf = ota_etc_dir.join("seed-laptops.conf");
    if !seed_conf.exists() {
        fs::write(
            &seed_conf,
            "# Optional explicit list of up to 10 designated OTA seed laptops (emergent ce://ota/cache endpoints or host:port)\n",
        )?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::{symlink, PermissionsExt};
        fs::set_permissions(&ota_sync_path, fs::Permissions::from_mode(0o755))?;
        fs::set_permissions(&desktop_always_path, fs::Permissions::from_mode(0o755))?;
        fs::set_permissions(&wifi_roam_path, fs::Permissions::from_mode(0o755))?;
        for (dir, unit) in [
            (&timers_dir, "ce-ota.timer"),
            (&timers_dir, "ce-wifi-roam.timer"),
            (&wants_dir, "ce-ota-watchdog.service"),
            (&wants_dir, "ce-ota-cache.service"),
            (&wants_dir, "ce-build-node.service"),
            (&wants_dir, "ce-desktop-always.service"),
            (&graphical_wants_dir, "ce-desktop-always.service"),
        ] {
            let link = dir.join(unit);
            let _ = fs::remove_file(&link);
            symlink(format!("/etc/systemd/system/{unit}"), &link)?;
        }
        let default_target = sys_dir.join("default.target");
        let _ = fs::remove_file(&default_target);
        symlink("/lib/systemd/system/graphical.target", &default_target)?;
    }
    Ok(())
}

/// Helper to create a fresh sovereign identity (re-exported for CLI convenience).
pub fn new_release_signing_identity() -> SovereignIdentity {
    SovereignIdentity::generate()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct StaticProbe(HealthSnapshot);
    impl HealthProbe for StaticProbe {
        fn check(&self) -> HealthSnapshot {
            self.0.clone()
        }
    }

    fn tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!("ce-ota-unit-{tag}-{nanos}"));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn unit_manifest_signature_and_tamper_rejection() {
        let work = tmp_dir("sig");
        let artifact = work.join("ce-os-shell-0.2.0.tar.zst");
        fs::write(&artifact, b"shell-bundle-payload-v0.2.0").unwrap();

        let release_id = SovereignIdentity::generate();
        let rogue_id = SovereignIdentity::generate();

        let manifest = OtaReleaseManifest::sign_for_artifact(
            &release_id.signing_key,
            OtaTier::ShellFabric,
            "ce-os-shell",
            "0.2.0",
            &artifact,
            "http://releases.ce-net.com/ce-os-shell-0.2.0.tar.zst",
            vec!["ce-os-shell".to_string()],
        )
        .unwrap();

        manifest
            .verify_signature(&[release_id.public_key_hex.clone()])
            .expect("valid signature must pass");

        // Untrusted key rejected
        assert!(manifest
            .verify_signature(&[rogue_id.public_key_hex.clone()])
            .is_err());

        // Tampered version rejected
        let mut tampered = manifest.clone();
        tampered.version = "0.2.1-evil".to_string();
        assert!(tampered
            .verify_signature(&[release_id.public_key_hex.clone()])
            .is_err());

        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn unit_watchdog_confirms_or_auto_rolls_back_to_slot_a() {
        let work = tmp_dir("wd");
        let root = work.join("rootfs");
        let wan = work.join("wan");
        fs::create_dir_all(&wan).unwrap();

        let payload = wan.join("ce-os-shell-0.3.0.pkg");
        fs::write(&payload, b"new-shell-slot-b-v0.3.0").unwrap();

        let release_signer = SovereignIdentity::generate();
        let device = SovereignIdentity::generate();
        let cap = device.mint_install_capability(3600);

        let manifest = OtaReleaseManifest::sign_for_artifact(
            &release_signer.signing_key,
            OtaTier::ShellFabric,
            "ce-os-shell",
            "0.3.0",
            &payload,
            "http://127.0.0.1:1/unused",
            vec!["ce-os-shell".to_string()],
        )
        .unwrap();

        let mut cache = LanReleaseCache::new(root.join("var/cache/ce-os/release-cache"));
        cache.wan_staging_dir = Some(wan);
        let engine = OtaEngine::new(root.clone(), cache);

        let rep = engine
            .apply_release(
                &manifest,
                &[release_signer.public_key_hex.clone()],
                &cap,
                &[device.public_key_hex.clone()],
                &device.node_id,
            )
            .unwrap();
        assert_eq!(rep.target_slot, Some(SlotId::B));
        assert_eq!(rep.state.state, SlotHealthState::Pending);
        assert_eq!(
            fs::read_link(root.join("opt/ce-os/slots/current")).unwrap(),
            Path::new("b")
        );

        // Simulate unhealthy boot at t + 60s -> still waiting within 120s window
        let unhealthy = StaticProbe(HealthSnapshot {
            ce_scale_healthy: true,
            ce_door_healthy: true,
            ce_os_shell_healthy: false,
        });
        let w1 = evaluate_watchdog_with_clock(
            &engine,
            &unhealthy,
            rep.state.switched_at_unix + 60,
            Some(rep.state.switched_uptime_secs.unwrap_or(0) + 60),
            &rep.state.switched_boot_id,
        )
        .unwrap();
        assert_eq!(w1.verdict, WatchdogVerdict::WaitingWithinDeadline);

        // Simulate unhealthy boot at t + 125s -> AUTOMATIC ROLLBACK to Slot A!
        let w2 = evaluate_watchdog_with_clock(
            &engine,
            &unhealthy,
            rep.state.switched_at_unix + 125,
            Some(rep.state.switched_uptime_secs.unwrap_or(0) + 125),
            &rep.state.switched_boot_id,
        )
        .unwrap();
        assert_eq!(w2.verdict, WatchdogVerdict::RolledBackToLastKnownGood);
        assert_eq!(w2.state.active_slot, SlotId::A);
        assert_eq!(w2.state.state, SlotHealthState::RolledBack);
        assert_eq!(
            fs::read_link(root.join("opt/ce-os/slots/current")).unwrap(),
            Path::new("a")
        );
        let grub_env = fs::read_to_string(root.join("boot/grub/ce-ota-slot.env")).unwrap();
        assert!(grub_env.contains("set ce_ota_slot=a"));

        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn unit_rt7_lan_cache_concurrent_50_peers_256kib() {
        let work = tmp_dir("rt7-lan50");
        let wan_dir = work.join("wan");
        let peer0_dir = work.join("peer0");
        fs::create_dir_all(&wan_dir).unwrap();
        fs::create_dir_all(&peer0_dir).unwrap();

        let payload: Vec<u8> = (0..(256 * 1024)).map(|i| ((i * 7 + 13) % 251) as u8).collect();
        let art = wan_dir.join("bundle-256k.bin");
        fs::write(&art, &payload).unwrap();

        let signer = SovereignIdentity::generate();
        let manifest = OtaReleaseManifest::sign_for_artifact(
            &signer.signing_key,
            OtaTier::ShellFabric,
            "ce-os-shell",
            "2.0.0",
            &art,
            "http://127.0.0.1:1/unused",
            vec![],
        )
        .unwrap();

        // Seed peer0 once from WAN
        let mut p0 = LanReleaseCache::new(peer0_dir.clone());
        p0.wan_staging_dir = Some(wan_dir);
        let first = p0.fetch_verified(&manifest).unwrap();
        assert_eq!(first.sha256, manifest.sha256);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = stop.clone();
        let srv_dir = peer0_dir.clone();
        let srv = std::thread::spawn(move || {
            let _ = serve_release_cache_http(listener, srv_dir, stop_c);
        });

        let mut handles = Vec::new();
        for idx in 0..50 {
            let cdir = work.join(format!("peer-{idx:02}"));
            let a = addr.clone();
            let m = manifest.clone();
            handles.push(std::thread::spawn(move || {
                let mut cache = LanReleaseCache::new(cdir);
                cache.lan_http_peers = vec![a];
                cache.wan_staging_dir = None;
                let res = cache.fetch_verified(&m).expect("LAN mirror fetch must succeed");
                assert_eq!(res.sha256, m.sha256);
                assert_eq!(res.size_bytes, 256 * 1024);
                assert!(matches!(res.source, FetchSource::LanPeerHttp(_)));
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(&addr);
        srv.join().unwrap();
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn unit_rt12_anti_rollback_blocks_downgrade_and_supports_authorized_override() {
        let work = tmp_dir("rt12-ar");
        let root = work.join("rootfs");
        let wan = work.join("wan");
        fs::create_dir_all(&wan).unwrap();

        let p1 = wan.join("shell-1.0.0.tar");
        let p2 = wan.join("shell-2.0.0.tar");
        let p2_old_ts = wan.join("shell-2.0.0-oldts.tar");
        fs::write(&p1, b"shell-v1.0.0-older").unwrap();
        fs::write(&p2, b"shell-v2.0.0-newer").unwrap();
        fs::write(&p2_old_ts, b"shell-v2.0.0-backdated-ts").unwrap();

        let signer = SovereignIdentity::generate();
        let device = SovereignIdentity::generate();
        let full_cap = device.mint_install_capability(3600);
        let apply_only_cap = CapabilityToken::mint_root(
            &device.signing_key,
            &device.verifying_key,
            device.node_id.clone(),
            vec![SCOPE_OTA_APPLY.to_string()],
            now_unix(),
            3600,
        );

        let m1 = OtaReleaseManifest::sign_for_artifact(
            &signer.signing_key,
            OtaTier::ShellFabric,
            "ce-os-shell",
            "1.0.0",
            &p1,
            "http://127.0.0.1:1/unused",
            vec![],
        )
        .unwrap();
        let m2 = OtaReleaseManifest::sign_for_artifact(
            &signer.signing_key,
            OtaTier::ShellFabric,
            "ce-os-shell",
            "2.0.0",
            &p2,
            "http://127.0.0.1:1/unused",
            vec![],
        )
        .unwrap();

        // Create a validly signed v2.0.0 manifest with a strictly older published_at_unix timestamp
        let mut m2_backdated = OtaReleaseManifest::sign_for_artifact(
            &signer.signing_key,
            OtaTier::ShellFabric,
            "ce-os-shell",
            "2.0.0",
            &p2_old_ts,
            "http://127.0.0.1:1/unused",
            vec![],
        )
        .unwrap();
        m2_backdated.published_at_unix = m2.published_at_unix.saturating_sub(600);
        let d = m2_backdated.canonical_digest();
        m2_backdated.signature_hex = hex::encode(signer.signing_key.sign(&d).to_bytes());

        let mut cache = LanReleaseCache::new(root.join("var/cache/ce-os/release-cache"));
        cache.wan_staging_dir = Some(wan);
        let engine = OtaEngine::new(root.clone(), cache);

        // Apply v2.0.0 -> succeeds and sets high-water mark
        let rep2 = engine
            .apply_release(
                &m2,
                &[signer.public_key_hex.clone()],
                &full_cap,
                &[device.public_key_hex.clone()],
                &device.node_id,
            )
            .unwrap();
        assert_eq!(rep2.state.active_version, "2.0.0");

        // Downgrade replay v1.0.0 -> MUST fail closed!
        let err_ver = engine
            .apply_release(
                &m1,
                &[signer.public_key_hex.clone()],
                &full_cap,
                &[device.public_key_hex.clone()],
                &device.node_id,
            )
            .unwrap_err();
        assert!(err_ver.to_string().contains("anti-rollback"), "got: {err_ver}");

        // Backdated published_at_unix replay -> MUST fail closed!
        let err_ts = engine
            .apply_release(
                &m2_backdated,
                &[signer.public_key_hex.clone()],
                &full_cap,
                &[device.public_key_hex.clone()],
                &device.node_id,
            )
            .unwrap_err();
        assert!(err_ts.to_string().contains("anti-rollback"), "got: {err_ts}");

        // Emergency --allow-rollback WITHOUT ce.ota.rollback cap -> MUST fail closed!
        let err_nocap = engine
            .apply_release_with_options(
                &m1,
                &[signer.public_key_hex.clone()],
                &apply_only_cap,
                &[device.public_key_hex.clone()],
                &device.node_id,
                true,
            )
            .unwrap_err();
        assert!(err_nocap.to_string().contains("rollback"), "got: {err_nocap}");

        // Emergency --allow-rollback WITH ce.ota.rollback cap -> succeeds!
        let rep_override = engine
            .apply_release_with_options(
                &m1,
                &[signer.public_key_hex.clone()],
                &full_cap,
                &[device.public_key_hex.clone()],
                &device.node_id,
                true,
            )
            .unwrap();
        assert_eq!(rep_override.state.active_version, "1.0.0");

        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn corrupt_slot_state_quarantines_and_recovers_cleanly() {
        let work = std::env::temp_dir().join(format!("ce-ota-corrupt-test-{}", now_unix()));
        let _ = fs::remove_dir_all(&work);
        let engine = OtaEngine::new(work.clone(), LanReleaseCache::new(work.join("cache")));
        let st = engine.ensure_initialized().unwrap();
        assert_eq!(st.active_slot, SlotId::A);

        fs::write(engine.state_path(), b"{\"active_slot\":\"b\",\"stat").unwrap();
        let rec1 = engine.load_state().expect("must recover from truncated slot-state.json");
        assert!(rec1.last_event.contains("recovered-from-corrupt-slot-state"));

        fs::write(engine.state_path(), &[0xff, 0xfe, 0x00, 0x80]).unwrap();
        let rec2 = engine.load_state().expect("must recover from invalid UTF-8 slot-state.json");
        assert!(rec2.last_event.contains("recovered-from-corrupt-slot-state"));

        let ota_dir = engine.state_path().parent().unwrap().to_path_buf();
        let corrupt_files: Vec<_> = fs::read_dir(&ota_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".corrupt."))
            .collect();
        assert!(!corrupt_files.is_empty(), "must create quarantine backup file");
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn dead_cmos_clock_jump_uses_monotonic_uptime() {
        let mut st = OtaSlotState::default();
        st.state = SlotHealthState::Pending;
        st.switched_boot_id = "boot-uuid-1".into();
        st.switched_uptime_secs = Some(10);

        // Case A: +26y CMOS 2000->2026 NTP heal after 30s -> MUST NOT false rollback!
        st.switched_at_unix = 946_684_800;
        let elapsed_fwd = compute_watchdog_elapsed(&st, 1_797_432_000, Some(40), "boot-uuid-1");
        assert_eq!(elapsed_fwd, 30);

        // Case B (BLOCKER-OS-3): +5h (+18,000s <= 86,400s) NTP jump after ce-clock-heal -> MUST NOT false rollback!
        st.switched_at_unix = 1_797_400_000;
        let elapsed_5h = compute_watchdog_elapsed(&st, 1_797_400_000 + 18_000, Some(25), "boot-uuid-1");
        assert_eq!(elapsed_5h, 15, "+5h NTP jump must use monotonic uptime (15s), NOT 18000s!");

        // Case C: Rebooted with dead CMOS clock at 1970 (behind switched_at_unix) -> after 130s uptime MUST roll back!
        st.switched_at_unix = 1_797_432_000;
        let elapsed_back = compute_watchdog_elapsed(&st, 946_684_800, Some(130), "boot-uuid-2");
        assert_eq!(elapsed_back, 130);

        // Case D: Fallback to wall-clock ONLY when /proc/uptime is unavailable (None)
        st.switched_at_unix = 5_000;
        assert_eq!(compute_watchdog_elapsed(&st, 5_125, None, ""), 125);
    }

    #[test]
    fn lan_cache_serves_latest_manifest_json_and_blocks_traversal() {
        let work = std::env::temp_dir().join(format!("ce-ota-lan-manifest-{}", now_unix()));
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(&work).unwrap();
        let sample = r#"{"schema_version":"ce-ota-release/v1","version":"2026.12.17-r11"}"#;
        fs::write(work.join("latest-manifest.json"), sample).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let dir_bg = work.clone();
        let handle = std::thread::spawn(move || {
            let _ = serve_release_cache_http(listener, dir_bg, stop_bg);
        });

        let dest = work.join("fetched.json");
        fetch_http_artifact(&addr.to_string(), "/release-cache/latest-manifest.json", &dest)
            .expect("LAN cache must serve latest-manifest.json");
        assert_eq!(fs::read_to_string(&dest).unwrap(), sample);

        // Path traversal must still be rejected with 404
        let bad_dest = work.join("bad.json");
        assert!(
            fetch_http_artifact(&addr.to_string(), "/release-cache/../etc/passwd", &bad_dest).is_err()
        );

        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn bootstrap_device_ota_cap_provisions_valid_ota_apply_capability() {
        let work = std::env::temp_dir().join(format!("ce-ota-bootcap-{}", now_unix()));
        let _ = fs::remove_dir_all(&work);
        let pub_id = bootstrap_device_ota_cap(&work).expect("bootstrap must succeed");
        assert!(work.join("sovereign.key").is_file());
        assert!(work.join("sovereign.pub").is_file());
        assert!(work.join("node-id").is_file());
        assert!(work.join("root-install.cap.json").is_file());

        let cap: CapabilityToken =
            serde_json::from_str(&fs::read_to_string(work.join("root-install.cap.json")).unwrap())
                .unwrap();
        cap.verify(
            &[pub_id.public_key_hex.clone()],
            &pub_id.node_id,
            &[SCOPE_OTA_APPLY],
            now_unix(),
        )
        .expect("bootstrapped cap must authorize ce.ota.apply");

        // Idempotent second call must preserve identity
        let pub_id2 = bootstrap_device_ota_cap(&work).expect("second bootstrap must be idempotent");
        assert_eq!(pub_id.public_key_hex, pub_id2.public_key_hex);
        assert_eq!(pub_id.node_id, pub_id2.node_id);

        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn corrupt_sovereign_key_is_quarantined_and_persisted_idempotently() {
        let work = std::env::temp_dir().join(format!("ce-ota-corrupt-key-{}", now_unix()));
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join("sovereign.key"), "NOT-A-VALID-KEY\n").unwrap();

        let id1 = bootstrap_device_ota_cap(&work).expect("first bootstrap must heal corrupt key");
        let id2 = bootstrap_device_ota_cap(&work).expect("second bootstrap must reuse persisted key");
        assert_eq!(id1.public_key_hex, id2.public_key_hex, "key must NOT rotate across calls");
        let loaded = load_signing_key_file(&work.join("sovereign.key"))
            .expect("sovereign.key must now be a valid persisted Ed25519 key");
        assert_eq!(hex::encode(loaded.verifying_key().as_bytes()), id1.public_key_hex);
        let has_quarantine = fs::read_dir(&work)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("sovereign.key.corrupt."));
        assert!(has_quarantine, "corrupt key must be quarantined");
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn load_signing_key_file_rejects_rsa_and_accepts_rfc8410_ed25519_pem() {
        fn b64_encode(bytes: &[u8]) -> String {
            const TAB: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut out = String::new();
            for chunk in bytes.chunks(3) {
                let b0 = chunk[0] as u32;
                let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
                let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
                let n = (b0 << 16) | (b1 << 8) | b2;
                out.push(TAB[((n >> 18) & 63) as usize] as char);
                out.push(TAB[((n >> 12) & 63) as usize] as char);
                out.push(if chunk.len() > 1 { TAB[((n >> 6) & 63) as usize] as char } else { '=' });
                out.push(if chunk.len() > 2 { TAB[(n & 63) as usize] as char } else { '=' });
            }
            out
        }

        let work = std::env::temp_dir().join(format!("ce-ota-pem-{}", now_unix()));
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(&work).unwrap();

        // 1. Valid RFC 8410 Ed25519 PKCS#8 v1 PEM
        let seed: [u8; 32] = [0x42; 32];
        let mut der_v1 = vec![
            0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22,
            0x04, 0x20,
        ];
        der_v1.extend_from_slice(&seed);
        let v1_path = work.join("ed25519-v1.pem");
        fs::write(
            &v1_path,
            format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", b64_encode(&der_v1)),
        )
        .unwrap();
        let sk1 = load_signing_key_file(&v1_path).expect("valid Ed25519 PKCS#8 v1 PEM must load");
        assert_eq!(sk1.to_bytes(), seed);

        // 2. Valid RFC 8410 Ed25519 PKCS#8 v2 PEM (must extract seed [16..48], NOT trailing pubkey!)
        let mut der_v2 = vec![
            0x30, 0x51, 0x02, 0x01, 0x01, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22,
            0x04, 0x20,
        ];
        der_v2.extend_from_slice(&seed);
        der_v2.extend_from_slice(&[0x81, 0x21, 0x00]); // trailing pubkey wrapper
        der_v2.extend_from_slice(&[0x99; 32]); // distinct pubkey bytes
        let v2_path = work.join("ed25519-v2.pem");
        fs::write(
            &v2_path,
            format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", b64_encode(&der_v2)),
        )
        .unwrap();
        let sk2 = load_signing_key_file(&v2_path).expect("valid Ed25519 PKCS#8 v2 PEM must load");
        assert_eq!(sk2.to_bytes(), seed, "must extract seed, never trailing public key");

        // 3. Non-Ed25519 (RSA OID 1.2.840.113549.1.1.1) PKCS#8 PEM MUST BE REJECTED
        let mut fake_rsa = vec![
            0x30, 0x40, 0x02, 0x01, 0x00, 0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7,
            0x0d, 0x01, 0x01, 0x01, 0x05, 0x00,
        ];
        fake_rsa.extend_from_slice(&[0xaa; 46]);
        let rsa_path = work.join("rsa.pem");
        fs::write(
            &rsa_path,
            format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", b64_encode(&fake_rsa)),
        )
        .unwrap();
        assert!(load_signing_key_file(&rsa_path).is_err(), "RSA PEM key must be strictly rejected");

        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn apply_release_executes_real_tarball_installer_into_target_root() {
        let work = std::env::temp_dir().join(format!("ce-ota-real-extract-{}", now_unix()));
        let _ = fs::remove_dir_all(&work);
        let root = work.join("target-root");
        let wan = work.join("wan");
        let payload_src = work.join("payload-src");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&wan).unwrap();
        fs::create_dir_all(payload_src.join("observatory-desktop")).unwrap();

        fs::write(
            payload_src.join("observatory-desktop/install-observatory-desktop-ota.sh"),
            "#!/usr/bin/env bash\nset -euo pipefail\nR=''\n[ \"${1:-}\" = '--root' ] && R=\"$2\"\nmkdir -p \"${R}/etc/ce-os\"\necho 'INSTALLED_BY_REAL_OTA' > \"${R}/etc/ce-os/real-ota-proof.txt\"\n",
        )
        .unwrap();

        let tar_path = wan.join("ce-os-observatory-desktop.tar.gz");
        let st = std::process::Command::new("tar")
            .args(["-C"])
            .arg(&payload_src)
            .args(["-czf"])
            .arg(&tar_path)
            .arg("observatory-desktop")
            .status()
            .unwrap();
        assert!(st.success());

        let release_id = SovereignIdentity::generate();
        let device_id = SovereignIdentity::generate();
        let cap = device_id.mint_install_capability(3600);
        let manifest = OtaReleaseManifest::sign_for_artifact(
            &release_id.signing_key,
            OtaTier::ShellFabric,
            "ce-os-observatory-desktop",
            "2026.12.17-r15",
            &tar_path,
            "https://ce-net.com/ota/ce-os-observatory-desktop.tar.gz",
            vec!["ce-ota-cache.service".into()],
        )
        .unwrap();

        let mut cache = LanReleaseCache::new(root.join("var/cache/ce-os/release-cache"));
        cache.wan_staging_dir = Some(wan.clone());
        let engine = OtaEngine::new(root.clone(), cache);

        let report = engine
            .apply_release(
                &manifest,
                &[release_id.public_key_hex.clone()],
                &cap,
                &[device_id.public_key_hex.clone()],
                &device_id.node_id,
            )
            .expect("real tarball OTA apply must succeed");

        assert!(
            report
                .reload_actions
                .iter()
                .any(|a| a == "extracted-and-installed:observatory-desktop-ota"),
            "must report real extraction & install action, got {:?}",
            report.reload_actions
        );
        assert_eq!(
            fs::read_to_string(root.join("etc/ce-os/real-ota-proof.txt"))
                .unwrap()
                .trim(),
            "INSTALLED_BY_REAL_OTA"
        );
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn fetch_https_artifact_bounded_rejects_non_https() {
        let dest = std::env::temp_dir().join("ce-ota-nonhttps.tmp");
        assert!(fetch_https_artifact_bounded("http://example.com/a.bin", &dest, 1024).is_err());
    }

    #[test]
    fn failing_shell_fabric_installer_does_not_poison_state_or_symlink() {
        let work = std::env::temp_dir().join(format!("ce-ota-no-poison-{}", now_unix()));
        let _ = fs::remove_dir_all(&work);
        let root = work.join("target-root");
        let wan = work.join("wan");
        let payload_src = work.join("payload-src");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&wan).unwrap();
        fs::create_dir_all(payload_src.join("observatory-desktop")).unwrap();

        fs::write(
            payload_src.join("observatory-desktop/install-observatory-desktop-ota.sh"),
            "#!/usr/bin/env bash\nexit 1\n",
        )
        .unwrap();
        let tar_path = wan.join("ce-os-observatory-desktop.tar.gz");
        assert!(std::process::Command::new("tar")
            .args(["-C"])
            .arg(&payload_src)
            .args(["-czf"])
            .arg(&tar_path)
            .arg("observatory-desktop")
            .status()
            .unwrap()
            .success());

        let release_id = SovereignIdentity::generate();
        let device_id = SovereignIdentity::generate();
        let cap = device_id.mint_install_capability(3600);
        let manifest = OtaReleaseManifest::sign_for_artifact(
            &release_id.signing_key,
            OtaTier::ShellFabric,
            "ce-os-observatory-desktop",
            "2026.12.17-r99",
            &tar_path,
            "https://ce-net.com/ota/ce-os-observatory-desktop.tar.gz",
            vec![],
        )
        .unwrap();

        let mut cache = LanReleaseCache::new(root.join("var/cache/ce-os/release-cache"));
        cache.wan_staging_dir = Some(wan.clone());
        let engine = OtaEngine::new(root.clone(), cache);
        let before = engine.ensure_initialized().unwrap();

        let res = engine.apply_release(
            &manifest,
            &[release_id.public_key_hex.clone()],
            &cap,
            &[device_id.public_key_hex.clone()],
            &device_id.node_id,
        );
        assert!(res.is_err(), "failing installer must fail apply_release");

        let after = engine.ensure_initialized().unwrap();
        assert_eq!(after.active_slot, before.active_slot, "active_slot must NOT flip on installer failure");
        assert_eq!(after.active_version, before.active_version, "active_version must NOT be poisoned");
        assert_eq!(after.max_applied_version, before.max_applied_version, "highwater must NOT be poisoned");
        assert!(after.channel_highwater.get("shell-fabric").is_none(), "channel_highwater must NOT be poisoned");
        assert_eq!(
            fs::read_link(engine.shell_slots_dir().join("current")).unwrap(),
            PathBuf::from("a"),
            "slots/current symlink must remain on slot a"
        );
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn grub_configs_match_write_grub_slot_env_and_squashfs_stages_into_live_dir() {
        let work = std::env::temp_dir().join(format!("ce-ota-grub-sync-{}", now_unix()));
        let _ = fs::remove_dir_all(&work);
        let root = work.join("root");
        fs::create_dir_all(root.join("live")).unwrap();

        let cache = LanReleaseCache::new(root.join("var/cache/ce-os/release-cache"));
        let engine = OtaEngine::new(root.clone(), cache);
        let mut st = engine.ensure_initialized().unwrap();
        st.active_slot = SlotId::B;
        st.active_version = "2026.12.17-r12".into();
        engine.write_grub_slot_env(&st).unwrap();

        let env_txt = fs::read_to_string(engine.grub_slot_env_path()).unwrap();
        assert!(env_txt.contains("set ce_ota_slot=b"));
        assert!(env_txt.contains("set CE_OTA_ACTIVE_SLOT=b"));

        let grub_installed = include_str!("../../grub/ce-os-theme/grub-ce-os.cfg");
        let grub_stick = include_str!("../../grub/ce-os-theme/grub-stick-ce-os.cfg");
        assert!(grub_installed.contains("ce.ota.slot=${ce_ota_slot}"));
        assert!(grub_stick.contains("ce.ota.slot=${ce_ota_slot}"));

        let sq_src = work.join("zzzzzzz-ce-os-custom.squashfs");
        fs::write(&sq_src, b"SQSH-TEST-DATA").unwrap();
        let actions = engine
            .install_verified_ota_payload(&sq_src, "zzzzzzz-ce-os-custom.squashfs", &[])
            .unwrap();
        assert!(actions.iter().any(|a| a.contains("live/zzzzzzz-ce-os-custom.squashfs")));
        assert_eq!(fs::read(root.join("live/zzzzzzz-ce-os-custom.squashfs")).unwrap(), b"SQSH-TEST-DATA");
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn emergent_udp_discovery_finds_ephemeral_serve_cache_port() {
        let work = std::env::temp_dir().join(format!("ce-ota-disc-{}", now_unix()));
        let _ = fs::remove_dir_all(&work);
        let reg = work.join("reg");
        fs::create_dir_all(&reg).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let (bound_udp, handle) = spawn_ota_cache_discovery_responder(
            41234,
            "127.0.0.1".into(),
            "node:test-seed".into(),
            "127.0.0.1:0",
            Arc::clone(&stop),
        )
        .unwrap();

        let peers = discover_lan_ota_cache_peers(
            &reg,
            &bound_udp.to_string(),
            Duration::from_millis(600),
            true,
        );
        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
        assert_eq!(peers, vec!["127.0.0.1:41234".to_string()]);
        assert!(parse_valid_host_port(r#"{"ok":true,"kind":"dns"}"#).is_none());
        assert_eq!(parse_valid_host_port("http://192.168.1.42:41234/release-cache"), Some("192.168.1.42:41234".into()));
        let _ = fs::remove_dir_all(&work);
    }
}
