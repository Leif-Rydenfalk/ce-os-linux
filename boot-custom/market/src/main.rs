//! [neon] author: neon
//! `ce-market` — Zero-Hardcoded-Endpoint Local + Mesh ce-net Cockpit:
//!   - Zero-jargon Visual 3-Step Getting Started Tutorial (Wi-Fi/Mesh -> Qwen 4 -> 1-Click Website)
//!   - Qwen 4 Chat (`ce://llm/qwen4-api` + `ce://llm/qwen4-local` + llama-server/ollama/ce-office-ai)
//!   - Real Website Builder & `ce://site/<slug>` Host Harness (`~/Sites/<slug>/index.html`,
//!     `POST /api/site/build`, `POST /api/site/list`, `GET /sites/<slug>/`, VS Code & ce.comms share)
//!   - Real `ce.comms` (`ce://comms/hub` via `POST /ce/call` + `https://coms.ce-net.com`)
//!   - Emberwild & ce-net Open-Source Games Launcher + `ce://market` Catalog
//!
//! Architectural rules:
//! - ZERO hardcoded localhost port literals.
//! - Primary discovery is emergent `ce://` `cell.registry` + `emergent-caps.json` + live local runtime scan.
//! - Persistent `ureq::Agent` HTTP/TLS client.
//! - Strictly lowercase `ce-net` and canonical `ce://` everywhere.

mod catalog;
mod thermal_gate;

use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CANONICAL_COMMS_WEB: &str = "https://coms.ce-net.com";
const DEFAULT_QWEN4_API_MODEL: &str = "qwen/qwen4-35b-a3b";
const MAX_REMOTE_SITE_BYTES: usize = 512 * 1024; // 512 KiB strict hosting cap
const MAX_CONCURRENT_CONNS: usize = 32;
const MAX_HEADER_BYTES_TOTAL: usize = 16 * 1024; // 16 KiB cap (stop 24 MiB header OOM)
const MAX_REQUEST_LINE_BYTES: usize = 4096;
const MAX_HEADER_COUNT: usize = 64;
const MAX_BODY_BYTES: usize = 1_048_576; // 1 MiB cap

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
static ACTIVE_CONNS: AtomicUsize = AtomicUsize::new(0);

fn lock_or_recover<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn is_enospc_error(msg: &str) -> bool {
    let low = msg.to_lowercase();
    low.contains("no space left")
        || low.contains("os error 28")
        || low.contains("file too large")
        || low.contains("os error 27")
        || low.contains("disk quota")
        || low.contains("os error 122")
        || low.contains("storage full")
}

/// Char-boundary-safe secret masking (never panics on multi-byte UTF-8 / emoji tokens).
fn mask_secret(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() > 8 {
        let head: String = chars.iter().take(4).collect();
        let tail: String = chars[chars.len() - 3..].iter().collect();
        format!("{head}...{tail}")
    } else {
        "configured".into()
    }
}

/// Durable atomic file write: creates unique `.tmp` with strict `mode` BEFORE writing bytes,
/// `write_all` + `sync_all`, removes `.tmp` on ANY error (never truncating existing files on ENOSPC),
/// atomically renames into place, and `fsync`s parent directory.
fn write_file_atomic(path: &Path, data: &[u8], mode: u32) -> Result<(), std::io::Error> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("state");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{fname}.tmp.{}.{seq}", std::process::id()));

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(mode);

    let write_res = (|| -> Result<(), std::io::Error> {
        let mut f = opts.open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    #[cfg(unix)]
    {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    }
    if let Ok(dir_f) = fs::File::open(parent) {
        let _ = dir_f.sync_all();
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarketItem {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub capability: String,
    pub summary: String,
    pub author: String,
    pub cell_uri: String,
    pub github_url: String,
    pub install_cmd: String,
    pub tags: Vec<String>,
    pub updated_unix: u64,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub replaces_commercial: Vec<String>,
    #[serde(default)]
    pub size_mb: u32,
    #[serde(default)]
    pub offline_friendly: bool,
    #[serde(default)]
    pub lan_cache_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CellAnnouncement {
    pub schema: String,
    pub capability: String,
    pub cell_uri: String,
    pub node_id: String,
    pub endpoint: String,
    pub pid: u32,
    pub announced_unix: u64,
    pub github_url: String,
}

#[derive(Debug, Clone)]
pub struct DiscoveredCell {
    pub ce_uri: String,
    pub endpoint: String,
    pub rpc_endpoint: String,
    pub model: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuiltSiteMeta {
    pub slug: String,
    pub title: String,
    pub prompt: String,
    pub ce_uri: String,
    pub live_path: String,
    pub lan_url: String,
    pub disk_path: String,
    pub generator: String,
    pub created_unix: u64,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub owner_handle: String,
    #[serde(default)]
    pub owner_name: String,
    #[serde(default)]
    pub org: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SharePayload {
    pub name: String,
    pub kind: Option<String>,
    pub capability: Option<String>,
    pub summary: String,
    pub author: Option<String>,
    pub github_url: Option<String>,
    pub cell_uri: Option<String>,
    pub tags: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InstallPayload {
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct QwenConfig {
    pub mode: String, // "auto" | "local" | "api"
    pub local_endpoint: String,
    pub local_model: String,
    pub api_base_url: String,
    pub api_model: String,
    pub api_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CommsConfig {
    pub hub_override: String,
    pub cap_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UserProfile {
    pub owner_handle: String,
    pub owner_name: String,
    pub org: String,
    pub location: String,
    pub mpesa: String,
    pub host_price_kes: u64,
    pub mesh_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BeaconState {
    pub last_ok: bool,
    pub last_unix: u64,
    pub last_status: String,
    pub last_endpoint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthPolicy {
    pub mode: String, // "approval_button" (default) | "optional_password"
    pub password_required: bool,
    pub password_configurable: bool,
    pub autologin: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password_hash: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password_salt: String,
    #[serde(default)]
    pub updated_unix: u64,
}

impl Default for AuthPolicy {
    fn default() -> Self {
        Self {
            mode: "approval_button".into(),
            password_required: false,
            password_configurable: true,
            autologin: true,
            password_hash: String::new(),
            password_salt: String::new(),
            updated_unix: 0,
        }
    }
}

pub struct MarketStore {
    pub data_dir: PathBuf,
    pub registry_dir: PathBuf,
    pub sites_dir: PathBuf,
    pub auth_policy_path: PathBuf,
    pub node_id: String,
    pub items: Mutex<Vec<MarketItem>>,
    pub qwen_lock: Mutex<()>,
    pub comms_lock: Mutex<()>,
    pub sites_lock: Mutex<()>,
    pub profile_lock: Mutex<()>,
    pub auth_lock: Mutex<()>,
    pub beacon_state: Mutex<BeaconState>,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn http_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(4))
            .timeout_read(Duration::from_secs(35))
            .timeout_write(Duration::from_secs(10))
            .build()
    })
}

fn normalize_ce_uri(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("cell://") {
        format!("ce://{rest}")
    } else {
        trimmed.to_string()
    }
}

fn normalize_bind_endpoint(raw: &str) -> String {
    let t = raw.trim().trim_end_matches('/');
    if let Some(rest) = t.strip_prefix("http://0.0.0.0:") {
        format!("http://127.0.0.1:{rest}")
    } else if let Some(rest) = t.strip_prefix("0.0.0.0:") {
        format!("http://127.0.0.1:{rest}")
    } else {
        t.to_string()
    }
}

fn is_safe_endpoint(ep: &str) -> bool {
    let t = ep.trim();
    t.starts_with("https://")
        || t.starts_with("http://127.0.0.1")
        || t.starts_with("http://localhost")
        || t.starts_with("http://10.")
        || t.starts_with("http://192.168.")
        || t.starts_with("http://100.")
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Pure-Rust FIPS 180-4 SHA-256 hex digest (zero external crates, musl-safe).
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = Vec::with_capacity(((data.len() + 9 + 63) / 64) * 64);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

fn detect_hostname() -> String {
    fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| env::var("HOSTNAME").ok().filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| "ce-os-laptop".to_string())
}

fn detect_lan_ip() -> String {
    // Prefer local interface table (zero hardcoded external IPs)
    if let Ok(out) = Command::new("hostname").arg("-I").output() {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            for tok in text.split_whitespace() {
                if tok.contains('.') && !tok.starts_with("127.") && !tok.starts_with("172.17.") && !tok.starts_with("169.254.") {
                    return tok.to_string();
                }
            }
            for tok in text.split_whitespace() {
                if tok.contains('.') && !tok.starts_with("127.") {
                    return tok.to_string();
                }
            }
        }
    }
    // Fallback: parse /proc/net/fib_trie for LOCAL host IPv4
    if let Ok(raw) = fs::read_to_string("/proc/net/fib_trie") {
        let mut last_ip: Option<String> = None;
        for line in raw.lines() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("|-- ") {
                if rest.split('.').count() == 4 && rest.chars().all(|c| c.is_ascii_digit() || c == '.') {
                    last_ip = Some(rest.to_string());
                }
            } else if t.contains("/32 host LOCAL") {
                if let Some(ip) = last_ip.as_ref() {
                    if !ip.starts_with("127.") && !ip.starts_with("172.17.") {
                        return ip.clone();
                    }
                }
            }
        }
    }
    "127.0.0.1".to_string()
}

fn default_sites_dir() -> PathBuf {
    if let Ok(custom) = env::var("CE_SITES_DIR") {
        if !custom.trim().is_empty() {
            return PathBuf::from(custom.trim());
        }
    }
    let home = env::var("HOME").unwrap_or_else(|_| "/home/user".to_string());
    PathBuf::from(home).join("Sites")
}

#[cfg(unix)]
fn is_trusted_registry_path(p: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    if let Ok(meta) = fs::symlink_metadata(p) {
        if meta.file_type().is_symlink() {
            return false;
        }
        if (meta.mode() & 0o002) != 0 {
            return false;
        }
        return true;
    }
    false
}

#[cfg(not(unix))]
fn is_trusted_registry_path(p: &Path) -> bool {
    p.exists()
}

fn trusted_registry_dirs(primary: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![primary.to_path_buf()];
    if let Ok(home) = env::var("HOME") {
        if !home.trim().is_empty() {
            let d1 = PathBuf::from(&home).join(".local/state/cell-registry");
            let d2 = PathBuf::from(&home).join(".local/state/ce-os/cell-registry");
            if !dirs.contains(&d1) {
                dirs.push(d1);
            }
            if !dirs.contains(&d2) {
                dirs.push(d2);
            }
        }
    }
    let sys = PathBuf::from("/run/ce-os/cell-registry");
    if !dirs.contains(&sys) {
        dirs.push(sys);
    }
    dirs
}

/// Skip multi-megabyte non-capability cache files when scanning `cell-registry/`.
fn is_cell_advert_file(name: &str) -> bool {
    if !name.ends_with(".json") {
        return false;
    }
    !matches!(name, "repos.json" | "rows.json" | "devices.json")
}

/// Emergent `ce://` capability discovery across trusted local/system `cell.registry` directories,
/// including BOTH per-cell `*.cell.json` manifests AND `emergent-caps.json` (`adverts[]`).
pub fn discover_ce_capability(
    primary_reg: &Path,
    target_uris: &[&str],
    self_port: Option<u16>,
) -> Option<DiscoveredCell> {
    let self_marker = self_port.map(|p| format!(":{p}"));
    for dir in trusted_registry_dirs(primary_reg) {
        if !is_trusted_registry_path(&dir) {
            continue;
        }
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();

        for p in entries {
            let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if !is_cell_advert_file(fname) || !is_trusted_registry_path(&p) {
                continue;
            }
            let Ok(meta) = fs::metadata(&p) else { continue };
            if meta.len() > 262_144 {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&p) else { continue };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else { continue };

            // Case A: emergent-caps.json (`adverts[]`)
            if let Some(adverts) = v.get("adverts").and_then(|a| a.as_array()) {
                for adv in adverts {
                    let mut advertised: Vec<String> = Vec::new();
                    for k in ["ce_uri", "cap", "capability"] {
                        if let Some(s) = adv.get(k).and_then(|x| x.as_str()) {
                            advertised.push(normalize_ce_uri(s));
                        }
                    }
                    let matched = target_uris
                        .iter()
                        .find(|want| advertised.iter().any(|a| a.eq_ignore_ascii_case(want)));
                    let Some(matched_uri) = matched else { continue };

                    let meta_val = adv
                        .get("meta_json")
                        .and_then(|m| m.as_str())
                        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
                    let raw_ep = meta_val
                        .as_ref()
                        .and_then(|m| m.get("endpoint").and_then(|x| x.as_str()))
                        .or_else(|| adv.get("door_addr").and_then(|x| x.as_str()))
                        .unwrap_or("");
                    let ep = normalize_bind_endpoint(raw_ep);
                    if !is_safe_endpoint(&ep) {
                        continue;
                    }
                    if let Some(ref m) = self_marker {
                        if ep.ends_with(m) {
                            continue;
                        }
                    }
                    let model = meta_val
                        .as_ref()
                        .and_then(|m| m.get("model").and_then(|x| x.as_str()))
                        .map(String::from);
                    return Some(DiscoveredCell {
                        ce_uri: (*matched_uri).to_string(),
                        rpc_endpoint: format!("{ep}/ce/call"),
                        endpoint: ep,
                        model,
                        source: format!("emergent-caps ({})", p.display()),
                    });
                }
                continue;
            }

            // Case B: per-cell JSON manifest (`ai.api.qwen4.cell.json`, `ce.comms.cell.json`, etc.)
            let mut advertised: Vec<String> = Vec::new();
            for key in ["ce_uri", "cell_uri", "capability", "cell"] {
                if let Some(s) = v.get(key).and_then(|x| x.as_str()) {
                    advertised.push(normalize_ce_uri(s));
                }
            }
            if let Some(arr) = v.get("capabilities").and_then(|x| x.as_array()) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        advertised.push(normalize_ce_uri(s));
                    }
                }
            }

            let matched_uri = target_uris
                .iter()
                .find(|want| advertised.iter().any(|a| a.eq_ignore_ascii_case(want)));
            let Some(matched_uri) = matched_uri else { continue };

            let raw_ep = v.get("endpoint").and_then(|x| x.as_str()).unwrap_or("");
            let ep = normalize_bind_endpoint(raw_ep);
            let rpc = v
                .get("rpc_endpoint")
                .and_then(|x| x.as_str())
                .map(normalize_bind_endpoint)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("{ep}/ce/call"));

            if !is_safe_endpoint(&ep) {
                continue;
            }
            if let Some(ref m) = self_marker {
                if ep.ends_with(m) {
                    continue;
                }
            }
            let model = v.get("model").and_then(|x| x.as_str()).map(String::from);
            return Some(DiscoveredCell {
                ce_uri: (*matched_uri).to_string(),
                endpoint: ep,
                rpc_endpoint: rpc,
                model,
                source: format!("cell.registry ({})", p.display()),
            });
        }
    }
    None
}

/// Auto-detect running local LLM server (`llama-server` non-embedding, `ce-office-ai`, or `ollama`)
/// cleanly from `/proc/<pid>/cmdline` and `OLLAMA_HOST` with ZERO hardcoded localhost port literals!
fn discover_running_local_llm_process() -> Option<DiscoveredCell> {
    if let Ok(oh) = env::var("OLLAMA_HOST") {
        let trimmed = oh.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            let ep = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                trimmed.to_string()
            } else {
                format!("http://{trimmed}")
            };
            if is_safe_endpoint(&ep) {
                return Some(DiscoveredCell {
                    ce_uri: "ce://llm/qwen4-local".into(),
                    rpc_endpoint: format!("{ep}/v1/chat/completions"),
                    endpoint: ep,
                    model: None,
                    source: "local ollama (OLLAMA_HOST)".into(),
                });
            }
        }
    }

    let Ok(rd) = fs::read_dir("/proc") else { return None };
    for ent in rd.flatten() {
        let fname = ent.file_name();
        let pid_str = fname.to_string_lossy();
        if !pid_str.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let cmd_path = ent.path().join("cmdline");
        let Ok(raw) = fs::read(&cmd_path) else { continue };
        if raw.is_empty() {
            continue;
        }
        let args: Vec<String> = raw
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).to_string())
            .collect();
        if args.is_empty() {
            continue;
        }
        let bin = Path::new(&args[0])
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let is_llama = bin.contains("llama-server") || bin.contains("ce-office-ai");
        if !is_llama {
            continue;
        }
        // Skip pure embedding models (e.g. embeddinggemma --embedding)
        if args.iter().any(|a| a == "--embedding" || a == "--embeddings") {
            continue;
        }
        let mut host = "127.0.0.1".to_string();
        let mut port_val: Option<u16> = None;
        let mut idx = 1;
        while idx < args.len() {
            if (args[idx] == "--port" || args[idx] == "-p") && idx + 1 < args.len() {
                port_val = args[idx + 1].parse::<u16>().ok();
                idx += 2;
                continue;
            }
            if args[idx] == "--host" && idx + 1 < args.len() {
                let h = args[idx + 1].trim();
                host = if h == "0.0.0.0" { "127.0.0.1".into() } else { h.to_string() };
                idx += 2;
                continue;
            }
            idx += 1;
        }
        if let Some(p) = port_val {
            let ep = format!("http://{host}:{p}");
            if is_safe_endpoint(&ep) {
                return Some(DiscoveredCell {
                    ce_uri: "ce://llm/qwen4-local".into(),
                    rpc_endpoint: format!("{ep}/v1/chat/completions"),
                    endpoint: ep,
                    model: None,
                    source: format!("local {bin} (pid {pid_str})"),
                });
            }
        }
    }
    None
}

pub fn default_catalog() -> Vec<MarketItem> {
    let ts = 1797398400;
    let lan_hint = "LAN peer cache: 1 village download caches locally & serves all 50 laptops without burning mobile data.";
    let mut items = vec![
        MarketItem {
            id: "ce-os-wayland-shell".into(),
            name: "ce-os Dark Observatory & 7 Skins".into(),
            kind: "cell-app".into(),
            capability: "ui.shell".into(),
            summary: "Canonical Dark Observatory desktop (foreman-observatory default) with hot-switchable obsidian-glass, nairobi-solar, nordic-mono, defab-tactical, shop-host & school-studio skins.".into(),
            author: "ce-net core".into(),
            cell_uri: "ce://os-shell".into(),
            github_url: "https://github.com/Leif-Rydenfalk/ce-os-linux/tree/main/desktop/wayland-shell".into(),
            install_cmd: "ce-wayland-shell skin list".into(),
            tags: vec!["observatory".into(), "shell".into(), "skins".into(), "rust".into()],
            updated_unix: ts,
            category: "ce-net Core".into(),
            replaces_commercial: vec!["Windows Shell".into(), "macOS Desktop".into()],
            size_mb: 12,
            offline_friendly: true,
            lan_cache_hint: lan_hint.into(),
        },
        MarketItem {
            id: "qwen4-ai-chat".into(),
            name: "Qwen 4 AI & 1-Click Website Builder".into(),
            kind: "cell-app".into(),
            capability: "ce://llm/qwen4-api".into(),
            summary: "Talk to Qwen 4 AI and build + host live ce://site/<slug> websites in 1 click using emergent ce://llm/qwen4-api and ce://llm/qwen4-local.".into(),
            author: "ce-net ai".into(),
            cell_uri: "ce://llm/qwen4-api".into(),
            github_url: "https://github.com/Leif-Rydenfalk/llm-mesh".into(),
            install_cmd: "ce-launch-qwen4".into(),
            tags: vec!["qwen4".into(), "ai".into(), "websites".into(), "llm".into()],
            updated_unix: ts,
            category: "ce-net Core".into(),
            replaces_commercial: vec!["ChatGPT Plus".into(), "Wix".into(), "Squarespace".into()],
            size_mb: 18,
            offline_friendly: true,
            lan_cache_hint: lan_hint.into(),
        },
        MarketItem {
            id: "ce-comms".into(),
            name: "ce.comms (ce://comms/hub Sovereign Super-App)".into(),
            kind: "cell-app".into(),
            capability: "ce://comms/hub".into(),
            summary: "Encrypted chats, people, AI coworkers, M-Pesa payments, capability grants, and POST /ce/call RPC over ce-net (coms.ce-net.com & local mesh).".into(),
            author: "ce-net core".into(),
            cell_uri: "ce://comms/hub".into(),
            github_url: "https://github.com/Leif-Rydenfalk/ce-os-linux".into(),
            install_cmd: "ce-launch-comms".into(),
            tags: vec!["comms".into(), "chat".into(), "mesh".into(), "encrypted".into()],
            updated_unix: ts,
            category: "ce-net Core".into(),
            replaces_commercial: vec!["Slack".into(), "Microsoft Teams".into(), "WhatsApp Business".into()],
            size_mb: 14,
            offline_friendly: true,
            lan_cache_hint: lan_hint.into(),
        },
        MarketItem {
            id: "emberwild-games".into(),
            name: "Emberwild & ce-net Open-Source Games".into(),
            kind: "cell-app".into(),
            capability: "games.launcher".into(),
            summary: "Play, mod in VS Code, and host Emberwild, Emberwild Kingdoms, Spacegame, and Grid-Game over ce-net with hardware Mesa/Vulkan GPU acceleration.".into(),
            author: "ce-net games".into(),
            cell_uri: "ce://games".into(),
            github_url: "https://github.com/Leif-Rydenfalk/emberwild-internal".into(),
            install_cmd: "ce-launch-games".into(),
            tags: vec!["emberwild".into(), "games".into(), "vulkan".into(), "modding".into()],
            updated_unix: ts,
            category: "ce-net Core".into(),
            replaces_commercial: vec!["Steam Storefront".into(), "Xbox Game Pass".into()],
            size_mb: 65,
            offline_friendly: true,
            lan_cache_hint: lan_hint.into(),
        },
        MarketItem {
            id: "ce-gpu-fabric".into(),
            name: "ce-gpu-fabric (One-Device GPU Pool)".into(),
            kind: "capability".into(),
            capability: "gpu.pool".into(),
            summary: "Multi-vendor GPU & CPU compute leasing (NVIDIA, AMD ROCm, Vulkan) gated by Ed25519 ce-cap tokens with owner thermal & AC ceilings.".into(),
            author: "ce-net core".into(),
            cell_uri: "ce://gpu-pool".into(),
            github_url: "https://github.com/Leif-Rydenfalk/ce-os-linux/tree/main/kernel/ce-gpu-fabric".into(),
            install_cmd: "ce-gpu-fabric probe --json".into(),
            tags: vec!["gpu".into(), "compute".into(), "capability".into(), "ce-cap".into()],
            updated_unix: ts,
            category: "ce-net Core".into(),
            replaces_commercial: vec!["AWS EC2 GPU".into(), "RunPod".into()],
            size_mb: 8,
            offline_friendly: true,
            lan_cache_hint: lan_hint.into(),
        },
        MarketItem {
            id: "ce-builder-kit".into(),
            name: "Builder Kit + Mesh Cell Publisher".into(),
            kind: "cell-app".into(),
            capability: "builder.publish".into(),
            summary: "Build apps, AI copilots, and .cell packages locally or over village mesh and announce them emergently to your local and global ce-net peers.".into(),
            author: "ce-net builders".into(),
            cell_uri: "ce://builder-kit".into(),
            github_url: "https://github.com/Leif-Rydenfalk/ce-os-linux".into(),
            install_cmd: "ce app install ce-builder-kit".into(),
            tags: vec!["builder".into(), "ai".into(), "publish".into(), "school".into()],
            updated_unix: ts,
            category: "ce-net Core".into(),
            replaces_commercial: vec!["Vercel".into(), "Heroku".into(), "Netlify".into()],
            size_mb: 16,
            offline_friendly: true,
            lan_cache_hint: lan_hint.into(),
        },
        MarketItem {
            id: "ce-compute-market".into(),
            name: "ce-net Compute & Capability Market".into(),
            kind: "capability".into(),
            capability: "compute.worker".into(),
            summary: "Offer idle laptop compute, AI inference, or CAD rendering to your village or global mesh with transparent capability grants and settlement.".into(),
            author: "ce-net market".into(),
            cell_uri: "ce://compute-worker".into(),
            github_url: "https://github.com/Leif-Rydenfalk/ce-compute-market".into(),
            install_cmd: "ce app install ce-compute-market".into(),
            tags: vec!["market".into(), "compute".into(), "mpesa".into(), "mesh".into()],
            updated_unix: ts,
            category: "ce-net Core".into(),
            replaces_commercial: vec!["AWS Cloud".into(), "Google Cloud".into()],
            size_mb: 10,
            offline_friendly: true,
            lan_cache_hint: lan_hint.into(),
        },
        MarketItem {
            id: "ce-school-studio".into(),
            name: "School Studio & Offline STEM AI Tutor".into(),
            kind: "cell-app".into(),
            capability: "edu.studio".into(),
            summary: "Classroom coding studio, local mesh AI tutor, collaborative notebooks, and instant student project showcase discovered via ce://school.".into(),
            author: "ce-net education".into(),
            cell_uri: "ce://school".into(),
            github_url: "https://github.com/Leif-Rydenfalk/ce-os-linux/tree/main/desktop/wayland-shell/skins/school-studio.toml".into(),
            install_cmd: "ce-wayland-shell skin set school-studio".into(),
            tags: vec!["school".into(), "stem".into(), "offline".into(), "ai".into()],
            updated_unix: ts,
            category: "ce-net Core".into(),
            replaces_commercial: vec!["Google Classroom".into(), "Coursera".into()],
            size_mb: 24,
            offline_friendly: true,
            lan_cache_hint: lan_hint.into(),
        },
        MarketItem {
            id: "ce-ota-engine".into(),
            name: "ce-ota (Flash Once, Update Forever)".into(),
            kind: "capability".into(),
            capability: "ota.sync".into(),
            summary: "Ed25519-signed 3-tier OTA engine with LAN-first peer release-cache and 120-second automatic A/B rollback watchdog.".into(),
            author: "ce-net core".into(),
            cell_uri: "ce://ota".into(),
            github_url: "https://github.com/Leif-Rydenfalk/ce-os-linux/tree/main/boot-custom".into(),
            install_cmd: "ce-ota status --target-root /".into(),
            tags: vec!["ota".into(), "security".into(), "ed25519".into(), "lan-cache".into()],
            updated_unix: ts,
            category: "ce-net Core".into(),
            replaces_commercial: vec!["Microsoft Intune".into(), "Jamf Pro".into()],
            size_mb: 6,
            offline_friendly: true,
            lan_cache_hint: lan_hint.into(),
        },
        MarketItem {
            id: "vscode".into(),
            name: "Visual Studio Code / VSCodium Launcher".into(),
            kind: "cell-app".into(),
            capability: "dev.editor".into(),
            summary: "1-click install Visual Studio Code / VSCodium to code, edit your ce://site websites, mod Emberwild, and publish .cell apps.".into(),
            author: "ce-net dev".into(),
            cell_uri: "ce://vscode".into(),
            github_url: "https://github.com/VSCodium/vscodium".into(),
            install_cmd: "ce app install vscode".into(),
            tags: vec!["vscode".into(), "editor".into(), "ide".into(), "modding".into()],
            updated_unix: ts,
            category: "ce-net Core".into(),
            replaces_commercial: vec!["Visual Studio".into(), "Cursor Pro".into()],
            size_mb: 140,
            offline_friendly: true,
            lan_cache_hint: lan_hint.into(),
        },
    ];
    items.extend(catalog::curated_replacement_items(ts));
    items
}

impl MarketStore {
    pub fn open(data_dir: PathBuf, registry_dir: PathBuf) -> Self {
        let sites_dir = default_sites_dir();
        Self::open_with_sites(data_dir, registry_dir, sites_dir)
    }

    pub fn open_with_sites(data_dir: PathBuf, registry_dir: PathBuf, sites_dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&data_dir);
        let _ = fs::create_dir_all(&registry_dir);
        let _ = fs::create_dir_all(&sites_dir);
        let node_id = env::var("CE_NODE_ID")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                fs::read_to_string("/etc/ce-os/identity/node-id")
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| "nodekey:local-sovereign".to_string());

        let mut items = default_catalog();
        let community_path = data_dir.join("community.jsonl");
        if let Ok(content) = fs::read_to_string(&community_path) {
            for line in content.lines() {
                if let Ok(item) = serde_json::from_str::<MarketItem>(line) {
                    if !items.iter().any(|existing| existing.id == item.id) {
                        items.push(item);
                    }
                }
            }
        }

        let auth_policy_path = env::var("CE_AUTH_POLICY")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/etc/ce-os/auth-policy.json"));

        Self {
            data_dir,
            registry_dir,
            sites_dir,
            auth_policy_path,
            node_id,
            items: Mutex::new(items),
            qwen_lock: Mutex::new(()),
            comms_lock: Mutex::new(()),
            sites_lock: Mutex::new(()),
            profile_lock: Mutex::new(()),
            auth_lock: Mutex::new(()),
            beacon_state: Mutex::new(BeaconState::default()),
        }
    }

    pub fn load_qwen_config(&self) -> QwenConfig {
        let _g = lock_or_recover(&self.qwen_lock);
        let p = self.data_dir.join("qwen4_config.json");
        let mut cfg = fs::read_to_string(&p)
            .ok()
            .and_then(|s| serde_json::from_str::<QwenConfig>(&s).ok())
            .unwrap_or_default();
        if cfg.mode.is_empty() {
            cfg.mode = "auto".into();
        }
        if cfg.local_endpoint.is_empty() {
            if let Ok(ep) = env::var("CE_QWEN4_LOCAL_BASE") {
                cfg.local_endpoint = ep.trim().trim_end_matches('/').to_string();
            }
        }
        if cfg.local_model.is_empty() {
            cfg.local_model = env::var("CE_QWEN4_LOCAL_MODEL").unwrap_or_else(|_| "qwen4-local".into());
        }
        if cfg.api_base_url.is_empty() {
            if let Ok(u) = env::var("CE_QWEN4_API_BASE").or_else(|_| env::var("OPENAI_BASE_URL")) {
                cfg.api_base_url = u.trim().trim_end_matches('/').to_string();
            }
        }
        if cfg.api_model.is_empty() {
            cfg.api_model = env::var("CE_QWEN4_API_MODEL").unwrap_or_else(|_| DEFAULT_QWEN4_API_MODEL.into());
        }
        if cfg.api_key.is_empty() {
            if let Ok(k) = env::var("CE_QWEN4_CAP_TOKEN")
                .or_else(|_| env::var("CE_CAP_TOKEN"))
                .or_else(|_| env::var("CE_QWEN_API_KEY"))
                .or_else(|_| env::var("OPENAI_API_KEY"))
            {
                cfg.api_key = k.trim().to_string();
            } else if let Ok(home) = env::var("HOME") {
                for rel in [".config/ce-net/ce-cap.token", ".local/state/ce-net/ce-cap.token"] {
                    let p = PathBuf::from(&home).join(rel);
                    if let Ok(raw) = fs::read_to_string(&p) {
                        let tok = raw.trim();
                        if !tok.is_empty() {
                            cfg.api_key = tok.to_string();
                            break;
                        }
                    }
                }
            }
        }
        cfg
    }

    pub fn save_qwen_config(&self, incoming: &serde_json::Value) -> Result<QwenConfig, String> {
        let mut cfg = self.load_qwen_config();
        if let Some(m) = incoming.get("mode").and_then(|v| v.as_str()) {
            if matches!(m, "auto" | "local" | "api") {
                cfg.mode = m.to_string();
            }
        }
        if let Some(u) = incoming.get("local_endpoint").and_then(|v| v.as_str()) {
            let trimmed = u.trim().trim_end_matches('/');
            if trimmed.is_empty() || is_safe_endpoint(trimmed) {
                cfg.local_endpoint = trimmed.to_string();
            }
        }
        if let Some(u) = incoming.get("api_base_url").and_then(|v| v.as_str()) {
            let trimmed = u.trim().trim_end_matches('/');
            if trimmed.is_empty() || is_safe_endpoint(trimmed) {
                cfg.api_base_url = trimmed.to_string();
            }
        }
        if let Some(m) = incoming.get("api_model").and_then(|v| v.as_str()) {
            if !m.trim().is_empty() {
                cfg.api_model = m.trim().to_string();
            }
        }
        if let Some(m) = incoming.get("local_model").and_then(|v| v.as_str()) {
            if !m.trim().is_empty() {
                cfg.local_model = m.trim().to_string();
            }
        }
        if let Some(k) = incoming.get("api_key").and_then(|v| v.as_str()) {
            let trimmed = k.trim();
            if trimmed == "__CLEAR__" {
                cfg.api_key.clear();
            } else if !trimmed.is_empty() {
                cfg.api_key = trimmed.to_string();
            }
        }

        let _g = lock_or_recover(&self.qwen_lock);
        let p = self.data_dir.join("qwen4_config.json");
        let serialized = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
        write_file_atomic(&p, serialized.as_bytes(), 0o600)
            .map_err(|e| format!("failed to save qwen4 config: {e}"))?;
        Ok(cfg)
    }

    pub fn load_comms_config(&self) -> CommsConfig {
        let _g = lock_or_recover(&self.comms_lock);
        let p = self.data_dir.join("comms_config.json");
        let mut cfg = fs::read_to_string(&p)
            .ok()
            .and_then(|s| serde_json::from_str::<CommsConfig>(&s).ok())
            .unwrap_or_default();
        if cfg.hub_override.is_empty() {
            if let Ok(u) = env::var("CE_COMMS_ENDPOINT") {
                cfg.hub_override = u.trim().trim_end_matches('/').to_string();
            }
        }
        if cfg.cap_token.is_empty() {
            if let Ok(t) = env::var("CE_COMMS_TOKEN").or_else(|_| env::var("CE_CAP_TOKEN")) {
                cfg.cap_token = t.trim().to_string();
            }
        }
        cfg
    }

    pub fn save_comms_config(&self, incoming: &serde_json::Value) -> Result<CommsConfig, String> {
        let mut cfg = self.load_comms_config();
        if let Some(u) = incoming.get("hub_override").and_then(|v| v.as_str()) {
            let trimmed = u.trim().trim_end_matches('/');
            if trimmed.is_empty() || is_safe_endpoint(trimmed) {
                cfg.hub_override = trimmed.to_string();
            }
        }
        if let Some(t) = incoming.get("cap_token").and_then(|v| v.as_str()) {
            let trimmed = t.trim();
            if trimmed == "__CLEAR__" {
                cfg.cap_token.clear();
            } else if !trimmed.is_empty() {
                cfg.cap_token = trimmed.to_string();
            }
        }

        let _g = lock_or_recover(&self.comms_lock);
        let p = self.data_dir.join("comms_config.json");
        let serialized = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
        write_file_atomic(&p, serialized.as_bytes(), 0o600)
            .map_err(|e| format!("failed to save comms config: {e}"))?;
        Ok(cfg)
    }

    pub fn load_profile(&self) -> UserProfile {
        let _g = lock_or_recover(&self.profile_lock);
        let p = self.data_dir.join("user_profile.json");
        let mut prof = fs::read_to_string(&p)
            .ok()
            .and_then(|s| serde_json::from_str::<UserProfile>(&s).ok())
            .unwrap_or_default();
        if prof.owner_handle.is_empty() {
            prof.owner_handle = env::var("USER")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(|s| slugify(&s))
                .unwrap_or_else(|| "builder".into());
        }
        if prof.owner_name.is_empty() {
            prof.owner_name = title_case_slug(&prof.owner_handle);
        }
        if prof.org.is_empty() {
            prof.org = "ce-net Kenya".into();
        }
        if prof.location.is_empty() {
            prof.location = "Nairobi, Kenya".into();
        }
        prof
    }

    pub fn save_profile(&self, incoming: &serde_json::Value) -> Result<UserProfile, String> {
        let mut prof = self.load_profile();
        if let Some(v) = incoming.get("owner_handle").and_then(|x| x.as_str()) {
            let clean = slugify(v);
            if !clean.is_empty() {
                prof.owner_handle = clean;
            }
        }
        if let Some(v) = incoming.get("owner_name").and_then(|x| x.as_str()) {
            if !v.trim().is_empty() {
                prof.owner_name = v.trim().chars().take(80).collect();
            }
        }
        if let Some(v) = incoming.get("org").and_then(|x| x.as_str()) {
            prof.org = v.trim().chars().take(80).collect();
        }
        if let Some(v) = incoming.get("location").and_then(|x| x.as_str()) {
            prof.location = v.trim().chars().take(80).collect();
        }
        if let Some(v) = incoming.get("mpesa").and_then(|x| x.as_str()) {
            prof.mpesa = v.trim().chars().take(48).collect();
        }
        if let Some(v) = incoming.get("host_price_kes").and_then(|x| x.as_u64()) {
            prof.host_price_kes = v.min(100_000);
        } else if let Some(s) = incoming.get("host_price_kes").and_then(|x| x.as_str()) {
            if let Ok(v) = s.trim().parse::<u64>() {
                prof.host_price_kes = v.min(100_000);
            }
        }
        if let Some(t) = incoming.get("mesh_token").and_then(|x| x.as_str()) {
            let trimmed = t.trim();
            if trimmed == "__CLEAR__" {
                prof.mesh_token.clear();
            } else if !trimmed.is_empty() {
                prof.mesh_token = trimmed.to_string();
            }
        }
        let _g = lock_or_recover(&self.profile_lock);
        let p = self.data_dir.join("user_profile.json");
        let raw = serde_json::to_string_pretty(&prof).map_err(|e| e.to_string())?;
        write_file_atomic(&p, raw.as_bytes(), 0o600)
            .map_err(|e| format!("failed to write profile: {e}"))?;
        Ok(prof)
    }

    pub fn effective_mesh_token(&self) -> String {
        let prof = self.load_profile();
        if !prof.mesh_token.trim().is_empty() {
            return prof.mesh_token.trim().to_string();
        }
        let comms = self.load_comms_config();
        if !comms.cap_token.trim().is_empty() {
            return comms.cap_token.trim().to_string();
        }
        if let Ok(t) = env::var("CE_MESH_TOKEN").or_else(|_| env::var("CE_CAP_TOKEN")) {
            let tr = t.trim();
            if !tr.is_empty() {
                return tr.to_string();
            }
        }
        if !cfg!(test) {
            if let Ok(home) = env::var("HOME") {
                for rel in [".config/ce-net/ce-cap.token", ".local/state/ce-net/ce-cap.token"] {
                    let p = PathBuf::from(&home).join(rel);
                    if let Ok(raw) = fs::read_to_string(&p) {
                        let tok = raw.trim();
                        if !tok.is_empty() {
                            return tok.to_string();
                        }
                    }
                }
            }
        }
        String::new()
    }

    /// Loads auth policy from local override or `/etc/ce-os/auth-policy.json`.
    /// If an existing auth-policy.json is corrupted/invalid UTF-8, quarantines it cleanly
    /// and FAILS CLOSED (`password_required: true, autologin: false`) instead of silently failing open!
    pub fn load_auth_policy(&self) -> (AuthPolicy, String, Option<String>) {
        let _g = lock_or_recover(&self.auth_lock);
        let local_override = self.data_dir.join("auth-policy.json");
        let candidates = [&local_override, &self.auth_policy_path];
        for path in candidates {
            if !path.exists() {
                continue;
            }
            match fs::read_to_string(path).and_then(|raw| {
                serde_json::from_str::<AuthPolicy>(&raw)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
            }) {
                Ok(mut pol) => {
                    if pol.mode.is_empty() {
                        pol.mode = "approval_button".into();
                    }
                    return (pol, path.display().to_string(), None);
                }
                Err(_) => {
                    // Quarantine corrupt policy file and FAIL CLOSED (never silently fail open!)
                    let qname = format!("{}.corrupt.{}", path.display(), now_unix());
                    let qpath = PathBuf::from(&qname);
                    let quarantined = if fs::rename(path, &qpath).is_ok() {
                        qname
                    } else {
                        let fallback = self
                            .data_dir
                            .join(format!("auth-policy.json.corrupt.{}", now_unix()));
                        let _ = fs::copy(path, &fallback);
                        fallback.display().to_string()
                    };
                    let fail_closed = AuthPolicy {
                        mode: "quarantined_corrupt".into(),
                        password_required: true,
                        password_configurable: true,
                        autologin: false,
                        password_hash: String::new(),
                        password_salt: String::new(),
                        updated_unix: now_unix(),
                    };
                    return (fail_closed, path.display().to_string(), Some(quarantined));
                }
            }
        }
        (AuthPolicy::default(), self.auth_policy_path.display().to_string(), None)
    }

    pub fn auth_policy_json(&self) -> serde_json::Value {
        let (pol, active_path, quarantined) = self.load_auth_policy();
        let is_corrupt = pol.mode == "quarantined_corrupt" || quarantined.is_some();
        let is_approval = !is_corrupt && (pol.mode != "optional_password" || !pol.password_required);
        let label = if is_corrupt {
            "Corrupt auth-policy.json Quarantined — Fail-Closed (Owner Action Needed)"
        } else if is_approval {
            "1-Click Approval Button (Default — No Password Required)"
        } else {
            "Optional Password Enabled (Can Switch Back to 1-Click Approval Anytime)"
        };
        serde_json::json!({
            "ok": !is_corrupt,
            "mode": if is_corrupt { "quarantined_corrupt" } else if is_approval { "approval_button" } else { "optional_password" },
            "password_required": !is_approval,
            "password_configurable": pol.password_configurable,
            "autologin": if is_corrupt { false } else { pol.autologin },
            "optional_password_enabled": !is_corrupt && !is_approval,
            "corrupt_quarantined": is_corrupt,
            "quarantined_path": quarantined,
            "label": label,
            "canonical_path": "/etc/ce-os/auth-policy.json",
            "active_path": active_path,
            "approval_binary": "/usr/local/bin/ce-approve",
            "mesh_auth": "Ed25519 cecap1 capability tokens (never password-based)",
            "updated_unix": pol.updated_unix
        })
    }

    pub fn save_auth_policy(&self, incoming: &serde_json::Value) -> Result<serde_json::Value, String> {
        let (mut pol, _, _) = self.load_auth_policy();
        let requested_mode = incoming
            .get("mode")
            .and_then(|v| v.as_str())
            .unwrap_or("approval_button")
            .trim();
        let want_pw = requested_mode == "optional_password"
            || incoming.get("password_required").and_then(|v| v.as_bool()) == Some(true);

        if want_pw {
            let pw = incoming.get("password").and_then(|v| v.as_str()).unwrap_or("");
            let confirm = incoming.get("confirm_password").and_then(|v| v.as_str()).unwrap_or(pw);
            if pw.len() < 6 {
                return Err("Optional password must be at least 6 characters (or leave passwordless 1-Click Approval Button enabled).".into());
            }
            if pw != confirm {
                return Err("Password confirmation does not match.".into());
            }
            let salt = format!("ceos-{}-{}", std::process::id(), now_unix());
            let digest = sha256_hex(format!("{salt}:{pw}").as_bytes());
            pol.mode = "optional_password".into();
            pol.password_required = true;
            pol.password_configurable = true;
            pol.autologin = incoming.get("autologin").and_then(|v| v.as_bool()).unwrap_or(false);
            pol.password_salt = salt;
            pol.password_hash = digest;
        } else {
            pol.mode = "approval_button".into();
            pol.password_required = false;
            pol.password_configurable = true;
            pol.autologin = true;
            pol.password_salt.clear();
            pol.password_hash.clear();
        }
        pol.updated_unix = now_unix();

        let _g = lock_or_recover(&self.auth_lock);
        // Public policy JSON written atomically to /etc/ce-os/auth-policy.json (exact canonical fields, zero hash secrets!)
        let canonical_public = serde_json::json!({
            "mode": pol.mode,
            "password_required": pol.password_required,
            "password_configurable": pol.password_configurable,
            "autologin": pol.autologin
        });
        let public_raw = serde_json::to_string_pretty(&canonical_public).unwrap_or_default();
        let wrote_canonical = write_file_atomic(&self.auth_policy_path, public_raw.as_bytes(), 0o644).is_ok();

        // Full local state written atomically with strict 0600 permissions BEFORE writing bytes
        let local_path = self.data_dir.join("auth-policy.json");
        let full_raw = serde_json::to_string_pretty(&pol).map_err(|e| e.to_string())?;
        write_file_atomic(&local_path, full_raw.as_bytes(), 0o600)
            .map_err(|e| format!("failed to persist auth policy: {e}"))?;
        drop(_g);

        let mut out = self.auth_policy_json();
        if let Some(obj) = out.as_object_mut() {
            obj.insert("wrote_canonical".into(), serde_json::Value::Bool(wrote_canonical));
        }
        Ok(out)
    }

    pub fn announce_capabilities(&self, port: u16) {
        let endpoint = format!("http://127.0.0.1:{port}");
        let pid = std::process::id();
        let ts = now_unix();
        let specs = [
            ("market.catalog", "ce://market"),
            ("ui.market", "ce://market"),
            ("ui.home", "ce://home"),
            ("ui.qwen4", "ce://qwen4"),
            ("games.launcher", "ce://games"),
        ];
        for (cap, uri) in specs {
            let ann = CellAnnouncement {
                schema: "ce-cell-registry/v1".into(),
                capability: cap.into(),
                cell_uri: uri.into(),
                node_id: self.node_id.clone(),
                endpoint: endpoint.clone(),
                pid,
                announced_unix: ts,
                github_url: "https://github.com/Leif-Rydenfalk/ce-os-linux/tree/main/boot-custom/market".into(),
            };
            let p = self.registry_dir.join(format!("{cap}.cell.json"));
            let raw = serde_json::to_string_pretty(&ann).unwrap_or_default();
            let _ = write_file_atomic(&p, raw.as_bytes(), 0o644);
        }
    }

    pub fn register_site_cell(&self, meta: &BuiltSiteMeta, port: u16) {
        let lan_ip = detect_lan_ip();
        let lan_ep = format!("http://{lan_ip}:{port}/sites/{}/", meta.slug);
        let ann = serde_json::json!({
            "schema": "ce-cell-registry/v1",
            "cell": format!("site.{}", meta.slug),
            "capability": format!("site.{}", meta.slug),
            "ce_uri": meta.ce_uri,
            "cell_uri": meta.ce_uri,
            "title": meta.title,
            "endpoint": lan_ep,
            "local_endpoint": format!("http://127.0.0.1:{port}/sites/{}/", meta.slug),
            "disk_path": meta.disk_path,
            "sha256": meta.sha256,
            "owner_handle": meta.owner_handle,
            "owner_name": meta.owner_name,
            "org": meta.org,
            "node_id": self.node_id,
            "pid": std::process::id(),
            "announced_unix": meta.created_unix,
            "capabilities": [meta.ce_uri, "ce://sites/host"]
        });
        let raw = serde_json::to_string_pretty(&ann).unwrap_or_default();
        let fname = format!("site.{}.cell.json", meta.slug);
        let _ = write_file_atomic(&self.registry_dir.join(&fname), raw.as_bytes(), 0o644);
        if !cfg!(test) {
            if let Ok(home) = env::var("HOME") {
                if !home.trim().is_empty() {
                    let user_reg = PathBuf::from(home).join(".local/state/cell-registry");
                    if user_reg.is_dir() && is_trusted_registry_path(&user_reg) {
                        let _ = write_file_atomic(&user_reg.join(&fname), raw.as_bytes(), 0o600);
                    }
                }
            }
        }
    }

    pub fn list_sites(&self, port: u16) -> Vec<BuiltSiteMeta> {
        let _g = lock_or_recover(&self.sites_lock);
        let lan_ip = detect_lan_ip();
        let mut sites = Vec::new();
        let Ok(rd) = fs::read_dir(&self.sites_dir) else { return sites };
        for ent in rd.flatten() {
            let dir = ent.path();
            if !dir.is_dir() {
                continue;
            }
            let index = dir.join("index.html");
            if !index.is_file() {
                continue;
            }
            let slug = dir
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            if !is_valid_slug(&slug) {
                continue;
            }
            let meta_path = dir.join("site.json");
            let mut meta = fs::read_to_string(&meta_path)
                .ok()
                .and_then(|s| serde_json::from_str::<BuiltSiteMeta>(&s).ok())
                .unwrap_or_else(|| BuiltSiteMeta {
                    slug: slug.clone(),
                    title: title_case_slug(&slug),
                    prompt: String::new(),
                    ce_uri: format!("ce://site/{slug}"),
                    live_path: format!("/sites/{slug}/"),
                    lan_url: format!("http://{lan_ip}:{port}/sites/{slug}/"),
                    disk_path: index.display().to_string(),
                    generator: "ce-os local site".into(),
                    created_unix: 0,
                    sha256: String::new(),
                    owner_handle: String::new(),
                    owner_name: String::new(),
                    org: String::new(),
                });
            meta.live_path = format!("/sites/{slug}/");
            meta.lan_url = format!("http://{lan_ip}:{port}/sites/{slug}/");
            meta.disk_path = index.display().to_string();
            if meta.sha256.is_empty() {
                if let Ok(bytes) = fs::read(&index) {
                    meta.sha256 = sha256_hex(&bytes);
                }
            }
            sites.push(meta);
        }
        sites.sort_by(|a, b| b.created_unix.cmp(&a.created_unix).then_with(|| a.slug.cmp(&b.slug)));
        sites
    }

    pub fn list_registry(&self) -> Vec<serde_json::Value> {
        let mut out = Vec::new();
        let mut seen = Vec::new();
        for dir in trusted_registry_dirs(&self.registry_dir) {
            if !is_trusted_registry_path(&dir) {
                continue;
            }
            if let Ok(rd) = fs::read_dir(&dir) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                    if !is_cell_advert_file(fname) || !is_trusted_registry_path(&p) {
                        continue;
                    }
                    if fs::metadata(&p).map(|m| m.len() > 262_144).unwrap_or(true) {
                        continue;
                    }
                    if let Ok(raw) = fs::read_to_string(&p) {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                            if v.get("adverts").is_some() {
                                continue;
                            }
                            let cap = v
                                .get("ce_uri")
                                .or_else(|| v.get("capability"))
                                .and_then(|x| x.as_str())
                                .unwrap_or("")
                                .to_string();
                            let uri = v
                                .get("cell_uri")
                                .or_else(|| v.get("ce_uri"))
                                .and_then(|x| x.as_str())
                                .unwrap_or(&cap)
                                .to_string();
                            let key = format!("{cap}|{uri}");
                            if !cap.is_empty() && !seen.contains(&key) {
                                seen.push(key);
                                out.push(serde_json::json!({
                                    "capability": cap,
                                    "cell_uri": normalize_ce_uri(&uri),
                                    "endpoint": v.get("endpoint").and_then(|x| x.as_str()).unwrap_or("")
                                }));
                            }
                        }
                    }
                }
            }
        }
        out
    }

    pub fn list(&self) -> Vec<MarketItem> {
        lock_or_recover(&self.items).clone()
    }

    pub fn share(&self, payload: SharePayload) -> Result<MarketItem, String> {
        let name = payload.name.trim().to_string();
        let summary = payload.summary.trim().to_string();
        if name.is_empty() || summary.is_empty() {
            return Err("name and summary are required".into());
        }
        let slug = slugify(&name);
        let ts = now_unix();
        let id = format!("community-{}-{}", slug, ts % 100_000);
        let github_url = payload
            .github_url
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "https://github.com/Leif-Rydenfalk/ce-os-linux".into());
        let cell_uri = payload
            .cell_uri
            .filter(|s| !s.trim().is_empty())
            .map(|s| normalize_ce_uri(&s))
            .unwrap_or_else(|| format!("ce://{slug}"));
        let capability = payload
            .capability
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("community.{slug}"));

        let item = MarketItem {
            id: id.clone(),
            name,
            kind: payload.kind.unwrap_or_else(|| "progress".into()),
            capability,
            summary,
            author: payload
                .author
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| self.node_id.clone()),
            cell_uri,
            github_url,
            install_cmd: format!("ce app install {id}"),
            tags: payload.tags.unwrap_or_else(|| vec!["community".into(), "mesh".into()]),
            updated_unix: ts,
            category: "Community Mesh".into(),
            replaces_commercial: Vec::new(),
            size_mb: 10,
            offline_friendly: true,
            lan_cache_hint: "Shared directly from peer laptop on ce-net.".into(),
        };

        let community_path = self.data_dir.join("community.jsonl");
        let line = serde_json::to_string(&item).map_err(|e| e.to_string())?;
        let mut content = fs::read_to_string(&community_path).unwrap_or_default();
        if !content.is_empty() && !content.ends_with('\n') {
            content.push('\n');
        }
        content.push_str(&line);
        content.push('\n');
        write_file_atomic(&community_path, content.as_bytes(), 0o644)
            .map_err(|e| format!("failed to persist share: {e}"))?;

        lock_or_recover(&self.items).insert(0, item.clone());
        Ok(item)
    }

    pub fn install_item(&self, id: &str) -> Result<serde_json::Value, String> {
        let item = lock_or_recover(&self.items)
            .iter()
            .find(|i| i.id == id)
            .cloned()
            .ok_or_else(|| format!("unknown item id: {id}"))?;

        let installed_dir = self.data_dir.join("installed");
        let _ = fs::create_dir_all(&installed_dir);
        let receipt_path = installed_dir.join(format!("{}.json", item.id));
        let receipt = serde_json::json!({
            "id": item.id,
            "name": item.name,
            "capability": item.capability,
            "cell_uri": item.cell_uri,
            "github_url": item.github_url,
            "installed_unix": now_unix(),
            "node_id": self.node_id,
            "status": "installed"
        });
        let raw_receipt = serde_json::to_string_pretty(&receipt).unwrap_or_default();
        write_file_atomic(&receipt_path, raw_receipt.as_bytes(), 0o644)
            .map_err(|e| format!("failed to write install receipt: {e}"))?;

        if let Some(skin) = item.install_cmd.strip_prefix("ce-wayland-shell skin set ") {
            let _ = Command::new("/usr/local/bin/ce-wayland-shell")
                .args(["skin", "set", skin.trim()])
                .status();
        }
        Ok(receipt)
    }
}

fn slugify(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = true;
    for c in raw.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').chars().take(40).collect::<String>();
    let clean = trimmed.trim_matches('-').to_string();
    if clean.is_empty() {
        "my-ce-site".to_string()
    } else {
        clean
    }
}

fn is_valid_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 48
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

fn title_case_slug(slug: &str) -> String {
    slug.split('-')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut ch = w.chars();
            match ch.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), ch.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn extract_site_title_and_slug(prompt: &str, explicit_title: Option<&str>) -> (String, String) {
    if let Some(t) = explicit_title.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        return (t.chars().take(64).collect(), slugify(t));
    }
    let low = prompt.to_lowercase();
    let candidate = if let Some(idx) = low.find(" for ") {
        prompt[idx + 5..].trim()
    } else if let Some(idx) = low.find(" about ") {
        prompt[idx + 7..].trim()
    } else if let Some(idx) = low.find(" called ") {
        prompt[idx + 8..].trim()
    } else {
        prompt.trim()
    };
    let stripped_punct = candidate
        .trim_start_matches(|c: char| matches!(c, '"' | '\'' | ':' | '-'))
        .split(&['.', '!', '?', '\n', ',', ':'][..])
        .next()
        .unwrap_or(candidate)
        .trim();
    let mut stripped = stripped_punct;
    let stripped_low = stripped_punct.to_lowercase();
    for sep in [
        " selling ",
        " with ",
        " featuring ",
        " offering ",
        " that ",
        " about ",
        " in ",
        " — ",
        " - ",
    ] {
        if let Some(pos) = stripped_low.find(sep) {
            if pos >= 3 {
                stripped = stripped_punct[..pos].trim();
                break;
            }
        }
    }
    let clean = stripped
        .strip_prefix("a ")
        .or_else(|| stripped.strip_prefix("an "))
        .or_else(|| stripped.strip_prefix("my "))
        .or_else(|| stripped.strip_prefix("our "))
        .or_else(|| stripped.strip_prefix("the "))
        .unwrap_or(stripped)
        .trim();
    let final_title = if clean.is_empty() {
        "My ce-net Website".to_string()
    } else {
        let mut words: Vec<String> = Vec::new();
        for w in clean.split_whitespace().take(6) {
            let mut ch = w.chars();
            if let Some(f) = ch.next() {
                words.push(format!("{}{}", f.to_uppercase(), ch.as_str()));
            }
        }
        words.join(" ")
    };
    let slug = slugify(&final_title);
    (final_title, slug)
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn extract_html_from_llm(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Some(start) = trimmed.find("```html") {
        let rest = &trimmed[start + 7..];
        let body = rest.split("```").next().unwrap_or(rest).trim();
        if body.to_lowercase().contains("<html") || body.to_lowercase().contains("<!doctype html") {
            return Some(body.to_string());
        }
    }
    if let Some(start) = trimmed.find("```") {
        let rest = &trimmed[start + 3..];
        let body = rest.split("```").next().unwrap_or(rest).trim();
        if body.to_lowercase().contains("<html") || body.to_lowercase().contains("<!doctype html") {
            return Some(body.to_string());
        }
    }
    let low = trimmed.to_lowercase();
    if let Some(pos) = low.find("<!doctype html").or_else(|| low.find("<html")) {
        let slice = trimmed[pos..].trim();
        if slice.len() > 200 {
            return Some(slice.to_string());
        }
    }
    None
}

fn clean_customer_tagline(title: &str, prompt: &str) -> String {
    let mut s = prompt.trim();
    let low = s.to_lowercase();
    for prefix in [
        "build a website for ",
        "create a website for ",
        "make a website for ",
        "design a website for ",
        "build a site for ",
        "create a site for ",
        "make a site for ",
        "website for ",
        "a website for ",
    ] {
        if low.starts_with(prefix) {
            s = s[prefix.len()..].trim();
            break;
        }
    }
    if s.to_lowercase().starts_with(&title.to_lowercase()) {
        let rest = s[title.len()..].trim_start_matches(|c: char| matches!(c, ' ' | '-' | ':' | ','));
        if !rest.is_empty() {
            let mut ch = rest.chars();
            if let Some(first) = ch.next() {
                return format!("{}{}", first.to_uppercase(), ch.as_str());
            }
        }
    }
    if s.eq_ignore_ascii_case(title) || s.is_empty() {
        format!("Quality local service, transparent pricing, and direct ordering — hosted live on ce-net.")
    } else {
        let mut ch = s.chars();
        match ch.next() {
            Some(first) => format!("{}{}", first.to_uppercase(), ch.as_str()),
            None => s.to_string(),
        }
    }
}

fn render_fallback_site_html(title: &str, slug: &str, prompt: &str, contact: &str) -> String {
    let t = html_escape(title);
    let s = html_escape(slug);
    let p = html_escape(&clean_customer_tagline(title, prompt));
    let c = html_escape(if contact.trim().is_empty() {
        "WhatsApp / M-Pesa / ce.comms"
    } else {
        contact.trim()
    });
    let low = prompt.to_lowercase();
    let (badge, c1_t, c1_d, c2_t, c2_d, c3_t, c3_d) = if low.contains("solar") || low.contains("power") || low.contains("energy") {
        (
            "CLEAN ENERGY · KENYA",
            "Solar Panels & Kits",
            "Reliable high-efficiency panels, lithium batteries, and home or shop backup systems sized for daily Kenya sunshine.",
            "Same-Day Installation",
            "Tested wiring, surge protection, and honest technical support from local certified installers.",
            "Pay Easily via M-Pesa",
            "Transparent pricing with instant M-Pesa receipt and ongoing remote performance support on ce-net.",
        )
    } else if low.contains("school") || low.contains("academy") || low.contains("tutor") || low.contains("student") {
        (
            "EDUCATION & BUILDERS",
            "Hands-On Projects",
            "Learn coding, AI, science, and real website building right on ce-os with zero barriers.",
            "Qwen 4 AI Study Coach",
            "Ask questions anytime in English or Swahili and get step-by-step explanations.",
            "Live Student Showcase",
            "Every student project publishes cleanly to ce://site so family and classmates can visit.",
        )
    } else if low.contains("food") || low.contains("farm") || low.contains("bakery") || low.contains("cafe") || low.contains("fresh") {
        (
            "FRESH LOCAL QUALITY",
            "Daily Fresh Selection",
            "Sourced directly from trusted local growers and makers with consistent daily quality.",
            "Fast Neighborhood Delivery",
            "Quick boda or pickup delivery right to your home, shop, or office.",
            "Simple M-Pesa Ordering",
            "Tap below to message your order directly and confirm delivery in minutes.",
        )
    } else {
        (
            "LIVE ON ce-net",
            "Quality Products & Service",
            "Built around real customer needs with fast response, honest pricing, and dependable local delivery.",
            "Custom Orders Welcome",
            "Tell us exactly what you need — we tailor packages for individuals, families, shops, and schools.",
            "Direct M-Pesa & WhatsApp",
            "Zero middleman fees. Reach us directly anytime or connect over ce.comms on ce-net.",
        )
    };

    format!(
        r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>{t} — Hosted on ce-net</title>
<style>
  :root {{ color-scheme:dark; --bg:#070807; --card:#0e110e; --well:#151915; --line:rgba(255,255,255,.11); --ink:#f2f3ef; --muted:#9aa097; --acc:#f5a524; --acc2:#ffc35a; --live:#9bd16b; }}
  * {{ box-sizing:border-box; }}
  body {{ margin:0; min-height:100vh; font:400 15px/1.6 system-ui,-apple-system,Segoe UI,Roboto,sans-serif; background:radial-gradient(ellipse at 75% 0%, rgba(245,165,36,.18), transparent 55%) no-repeat, var(--bg); color:var(--ink); }}
  .wrap {{ max-width:1040px; margin:0 auto; padding:28px 20px 64px; }}
  nav {{ display:flex; align-items:center; justify-content:space-between; gap:12px; padding-bottom:18px; border-bottom:1px solid var(--line); }}
  .logo {{ font-weight:800; font-size:17px; letter-spacing:.03em; display:flex; align-items:center; gap:8px; }}
  .dot {{ width:9px; height:9px; border-radius:50%; background:var(--live); display:inline-block; }}
  .pill {{ display:inline-flex; align-items:center; gap:6px; padding:4px 10px; border-radius:3px; border:1px solid rgba(245,165,36,.45); background:rgba(245,165,36,.12); color:var(--acc); font:600 11px ui-monospace,monospace; letter-spacing:.08em; }}
  .hero {{ padding:44px 0 32px; display:grid; grid-template-columns:1.35fr 1fr; gap:26px; align-items:center; }}
  h1 {{ margin:12px 0 12px; font-size:clamp(30px,4.8vw,48px); line-height:1.1; letter-spacing:-.02em; }}
  .lead {{ color:var(--muted); font-size:17px; max-width:560px; margin:0 0 22px; }}
  .cta-row {{ display:flex; flex-wrap:wrap; gap:10px; }}
  .btn {{ display:inline-flex; align-items:center; justify-content:center; padding:12px 20px; border-radius:3px; font-weight:700; text-decoration:none; border:1px solid var(--line); background:var(--well); color:var(--ink); cursor:pointer; font-size:14px; }}
  .btn.primary {{ background:var(--acc); color:#130d00; border-color:var(--acc); }}
  .btn.primary:hover {{ background:var(--acc2); }}
  .hero-box {{ background:var(--card); border:1px solid rgba(245,165,36,.35); border-radius:4px; padding:20px; }}
  .stat-row {{ display:grid; grid-template-columns:1fr 1fr; gap:10px; margin-top:12px; }}
  .stat {{ background:var(--well); border:1px solid var(--line); border-radius:3px; padding:12px; }}
  .stat b {{ display:block; font-size:20px; color:var(--acc); }}
  .stat span {{ font-size:12px; color:var(--muted); }}
  .grid {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(260px,1fr)); gap:14px; margin:24px 0 34px; }}
  .card {{ background:var(--card); border:1px solid var(--line); border-radius:4px; padding:20px; }}
  .card h3 {{ margin:0 0 8px; font-size:17px; color:var(--ink); }}
  .card p {{ margin:0; color:var(--muted); font-size:14px; }}
  .contact {{ background:var(--card); border:1px solid rgba(155,209,107,.35); border-radius:4px; padding:22px; display:grid; grid-template-columns:1.2fr 1fr; gap:18px; align-items:center; }}
  input,textarea {{ width:100%; background:#070807; color:var(--ink); border:1px solid var(--line); border-radius:3px; padding:10px 12px; font:inherit; margin-bottom:10px; }}
  footer {{ margin-top:42px; padding-top:18px; border-top:1px solid var(--line); display:flex; flex-wrap:wrap; justify-content:space-between; gap:10px; font:500 12px ui-monospace,monospace; color:var(--muted); }}
  #reply {{ margin-top:8px; color:var(--live); font-weight:600; display:none; }}
  @media (max-width: 780px) {{ .hero,.contact {{ grid-template-columns:1fr; }} }}
</style>
</head>
<body>
<div class="wrap">
  <nav>
    <div class="logo"><span class="dot"></span> {t}</div>
    <span class="pill">ce://site/{s}</span>
  </nav>
  <section class="hero">
    <div>
      <span class="pill">{badge}</span>
      <h1>{t}</h1>
      <p class="lead">{p}</p>
      <div class="cta-row">
        <a class="btn primary" href="#contact">Order / Book Now</a>
        <a class="btn" href="#services">Explore Services</a>
      </div>
    </div>
    <div class="hero-box">
      <div style="font:600 11px ui-monospace,monospace;color:var(--live);letter-spacing:.08em;">LIVE ON ce-net MESH</div>
      <h3 style="margin:6px 0 6px;">Ready for Customers Today</h3>
      <p style="margin:0;color:var(--muted);font-size:13.5px;">Hosted directly from this laptop on ce-os. Edit any word or color in VS Code and refresh to see changes instantly.</p>
      <div class="stat-row">
        <div class="stat"><b>99%</b><span>Direct to owner</span></div>
        <div class="stat"><b>24/7</b><span>Local + mesh live</span></div>
      </div>
    </div>
  </section>

  <section id="services" class="grid">
    <article class="card"><h3>{c1_t}</h3><p>{c1_d}</p></article>
    <article class="card"><h3>{c2_t}</h3><p>{c2_d}</p></article>
    <article class="card"><h3>{c3_t}</h3><p>{c3_d}</p></article>
  </section>

  <section id="contact" class="contact">
    <div>
      <span class="pill" style="border-color:rgba(155,209,107,.45);color:var(--live);background:rgba(155,209,107,.12);">DIRECT CONTACT</span>
      <h2 style="margin:10px 0 6px;">Get in Touch with {t}</h2>
      <p style="margin:0;color:var(--muted);">Reach us directly via <strong>{c}</strong>. Fast replies, clear quotes, and local support.</p>
    </div>
    <form id="inqForm">
      <input required placeholder="Your name or phone / WhatsApp" />
      <textarea rows="2" required placeholder="How can we help you today?"></textarea>
      <button class="btn primary" type="submit" style="width:100%;">Send Inquiry</button>
      <div id="reply">Message received! {t} will follow up shortly via {c}.</div>
    </form>
  </section>

  <footer>
    <span>ce://site/{s} · Hosted on ce-os</span>
    <span>Built in 1 click on ce-net</span>
  </footer>
</div>
<script>
document.getElementById('inqForm').addEventListener('submit', function(e) {{
  e.preventDefault();
  document.getElementById('reply').style.display = 'block';
  e.target.reset();
}});
</script>
</body>
</html>"##
    )
}

fn post_json_ureq(
    url: &str,
    payload: &serde_json::Value,
    bearer: Option<&str>,
) -> Result<(u16, serde_json::Value), String> {
    post_json_ureq_timeout(url, payload, bearer, None)
}

fn post_json_ureq_timeout(
    url: &str,
    payload: &serde_json::Value,
    bearer: Option<&str>,
    timeout_secs: Option<u64>,
) -> Result<(u16, serde_json::Value), String> {
    let mut req = http_agent()
        .post(url)
        .set("Content-Type", "application/json")
        .set("Accept", "application/json");
    if let Some(secs) = timeout_secs {
        req = req.timeout(Duration::from_secs(secs));
    }
    if let Some(tok) = bearer {
        if !tok.trim().is_empty() {
            req = req.set("Authorization", &format!("Bearer {}", tok.trim()));
        }
    }
    let body_str = serde_json::to_string(payload).map_err(|e| e.to_string())?;
    match req.send_string(&body_str) {
        Ok(resp) => {
            let code = resp.status();
            let text = resp.into_string().unwrap_or_default();
            let parsed = serde_json::from_str::<serde_json::Value>(&text)
                .unwrap_or_else(|_| serde_json::json!({"ok": code < 300, "text": text}));
            Ok((code, parsed))
        }
        Err(ureq::Error::Status(code, resp)) => {
            let text = resp.into_string().unwrap_or_default();
            let parsed = serde_json::from_str::<serde_json::Value>(&text)
                .unwrap_or_else(|_| serde_json::json!({"ok": false, "error": text}));
            Ok((code, parsed))
        }
        Err(e) => Err(format!("transport error: {e}")),
    }
}

fn resolve_comms_hub(store: &MarketStore, self_port: u16) -> (String, String, String) {
    let cfg = store.load_comms_config();
    if !cfg.hub_override.is_empty() && is_safe_endpoint(&cfg.hub_override) {
        let base = cfg.hub_override.trim_end_matches('/').to_string();
        return (base.clone(), format!("{base}/ce/call"), "configured override".into());
    }
    if let Some(cell) = discover_ce_capability(
        &store.registry_dir,
        &["ce://comms/hub", "ce://comms", "ce.comms"],
        Some(self_port),
    ) {
        return (cell.endpoint, cell.rpc_endpoint, format!("ce://comms/hub via {}", cell.source));
    }
    (
        CANONICAL_COMMS_WEB.to_string(),
        format!("{CANONICAL_COMMS_WEB}/ce/call"),
        "ce://comms/hub (coms.ce-net.com)".to_string(),
    )
}

fn probe_comms_status(store: &MarketStore, self_port: u16) -> serde_json::Value {
    let (hub_url, rpc_url, source) = resolve_comms_hub(store, self_port);
    let cfg = store.load_comms_config();
    let token_masked = mask_secret(&cfg.cap_token);
    serde_json::json!({
        "ce_uri": "ce://comms/hub",
        "hub_url": hub_url,
        "rpc_url": rpc_url,
        "source": source,
        "token_configured": !cfg.cap_token.is_empty(),
        "token_masked": token_masked,
        "hub_override": cfg.hub_override,
        "canonical_web": CANONICAL_COMMS_WEB,
        "capabilities": [
            "ce://comms/hub",
            "ce://comms/send",
            "ce://comms/dm",
            "ce://comms/group",
            "ce://comms/contacts",
            "ce://comms/work"
        ]
    })
}

fn forward_comms_ce_call(
    store: &MarketStore,
    self_port: u16,
    payload: &serde_json::Value,
) -> (u16, serde_json::Value) {
    let (_hub_url, rpc_url, source) = resolve_comms_hub(store, self_port);
    let cfg = store.load_comms_config();
    let mut forwarded = payload.clone();
    if let Some(obj) = forwarded.as_object_mut() {
        if let Some(raw_cap) = obj.get("cap").and_then(|v| v.as_str()).map(String::from) {
            obj.insert("cap".into(), serde_json::Value::String(normalize_ce_uri(&raw_cap)));
        }
    }
    let bearer = if cfg.cap_token.is_empty() {
        None
    } else {
        Some(cfg.cap_token.as_str())
    };
    match post_json_ureq(&rpc_url, &forwarded, bearer) {
        Ok((code, mut val)) => {
            if let Some(obj) = val.as_object_mut() {
                obj.insert("rpc_url".into(), serde_json::Value::String(rpc_url));
                obj.insert("source".into(), serde_json::Value::String(source));
            }
            (code, val)
        }
        Err(e) => (
            502,
            serde_json::json!({
                "ok": false,
                "error": e,
                "rpc_url": rpc_url,
                "source": source,
                "hint": "Start local ce.comms (ce://comms/hub) or connect to https://coms.ce-net.com"
            }),
        ),
    }
}

fn discover_qwen4_endpoints(
    store: &MarketStore,
    self_port: u16,
) -> (Option<DiscoveredCell>, Option<DiscoveredCell>) {
    let local_cell = discover_ce_capability(
        &store.registry_dir,
        &[
            "ce://llm/qwen4-local",
            "ce://llm/qwen4",
            "llm.qwen4.local",
            "llm.qwen4",
            "ce-office-ai",
        ],
        Some(self_port),
    )
    .or_else(discover_running_local_llm_process);

    let api_cell = discover_ce_capability(
        &store.registry_dir,
        &["ce://llm/qwen4-api", "ai.api.qwen4", "llm.qwen4.api"],
        Some(self_port),
    );
    (local_cell, api_cell)
}

fn probe_qwen4_status(store: &MarketStore, self_port: u16) -> serde_json::Value {
    let cfg = store.load_qwen_config();
    let (local_cell, api_cell) = discover_qwen4_endpoints(store, self_port);

    let local_endpoint = local_cell
        .as_ref()
        .map(|c| c.endpoint.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cfg.local_endpoint.clone());
    let local_source = local_cell
        .as_ref()
        .map(|c| c.source.clone())
        .unwrap_or_else(|| {
            if !cfg.local_endpoint.is_empty() {
                "configured local endpoint".into()
            } else {
                "standby (offline builder ready)".into()
            }
        });

    let api_endpoint = api_cell
        .as_ref()
        .map(|c| c.endpoint.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cfg.api_base_url.clone());
    let api_model = api_cell
        .as_ref()
        .and_then(|c| c.model.clone())
        .unwrap_or_else(|| cfg.api_model.clone());
    let api_source = api_cell
        .as_ref()
        .map(|c| c.source.clone())
        .unwrap_or_else(|| {
            if !cfg.api_base_url.is_empty() {
                "configured API endpoint".into()
            } else {
                "standby (add key or connect mesh)".into()
            }
        });

    let key_masked = mask_secret(&cfg.api_key);

    let local_ready = !local_endpoint.is_empty();
    let api_ready = !api_endpoint.is_empty();
    let friendly_status = if api_ready && local_ready {
        format!("Qwen 4 Live (ce://llm/qwen4-api + local)")
    } else if api_ready {
        format!("Qwen 4 Live (ce://llm/qwen4-api · {api_model})")
    } else if local_ready {
        format!("Qwen 4 Local Ready ({local_source})")
    } else {
        "Qwen 4 Standby · Instant Builder Ready".to_string()
    };

    serde_json::json!({
        "mode": cfg.mode,
        "ready": local_ready || api_ready,
        "friendly_status": friendly_status,
        "local_ready": local_ready,
        "local_ce_uri": "ce://llm/qwen4-local",
        "local_endpoint": local_endpoint,
        "local_source": local_source,
        "local_model": cfg.local_model,
        "api_ready": api_ready,
        "api_ce_uri": "ce://llm/qwen4-api",
        "api_base_url": api_endpoint,
        "api_source": api_source,
        "api_model": api_model,
        "api_configured": !cfg.api_key.is_empty() || api_cell.is_some(),
        "api_key_masked": key_masked,
    })
}

fn call_openai_chat_endpoint(
    base_url: &str,
    model: &str,
    messages: &[serde_json::Value],
    bearer: Option<&str>,
    max_tokens: u32,
    timeout_secs: Option<u64>,
) -> Result<String, String> {
    let trimmed = base_url.trim().trim_end_matches('/');
    let url = if trimmed.ends_with("/chat/completions") {
        trimmed.to_string()
    } else if trimmed.ends_with("/v1") {
        format!("{trimmed}/chat/completions")
    } else {
        format!("{trimmed}/v1/chat/completions")
    };
    let payload = serde_json::json!({
        "model": model,
        "messages": messages,
        "temperature": 0.6,
        "max_tokens": max_tokens
    });
    let (code, resp) = post_json_ureq_timeout(&url, &payload, bearer, timeout_secs)?;
    if code < 300 {
        if let Some(txt) = resp
            .pointer("/choices/0/message/content")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            return Ok(txt.trim().to_string());
        }
        if let Some(txt) = resp
            .pointer("/message/content")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            return Ok(txt.trim().to_string());
        }
    }
    let err = resp
        .pointer("/error/message")
        .or_else(|| resp.get("error"))
        .and_then(|v| v.as_str())
        .unwrap_or("empty completion");
    Err(format!("HTTP {code}: {err}"))
}

fn execute_qwen4_chat(
    store: &MarketStore,
    self_port: u16,
    prompt: &str,
    history: &[serde_json::Value],
    req_mode: Option<&str>,
    max_tokens: u32,
    system_override: Option<&str>,
) -> (String, String, u64, bool) {
    let t0 = Instant::now();
    let cfg = store.load_qwen_config();
    let mode = req_mode.unwrap_or(cfg.mode.as_str());

    let sys = system_override.unwrap_or(
        "You are Qwen 4 running on ce-os (ce-net). Give friendly, clear, step-by-step answers with zero jargon for shop owners, technicians, students, and families. Always spell ce-net lowercase and use canonical ce:// URIs.",
    );
    let mut messages = vec![serde_json::json!({ "role": "system", "content": sys })];
    for m in history.iter().rev().take(12).rev() {
        if let (Some(role), Some(content)) = (
            m.get("role").and_then(|v| v.as_str()),
            m.get("content").and_then(|v| v.as_str()),
        ) {
            if matches!(role, "user" | "assistant") && !content.trim().is_empty() {
                messages.push(serde_json::json!({ "role": role, "content": content }));
            }
        }
    }
    if messages.last().and_then(|m| m.get("content").and_then(|c| c.as_str())) != Some(prompt) {
        messages.push(serde_json::json!({ "role": "user", "content": prompt }));
    }

    let (local_cell, api_cell) = discover_qwen4_endpoints(store, self_port);

    let try_api = || -> Result<(String, String), String> {
        let ep = api_cell
            .as_ref()
            .map(|c| c.endpoint.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| cfg.api_base_url.clone());
        if ep.is_empty() {
            return Err("No ce://llm/qwen4-api gateway discovered yet.".into());
        }
        let model = api_cell
            .as_ref()
            .and_then(|c| c.model.clone())
            .unwrap_or_else(|| cfg.api_model.clone());
        let bearer = if cfg.api_key.is_empty() {
            None
        } else {
            Some(cfg.api_key.as_str())
        };
        let timeout = if system_override.is_some() { Some(18) } else { None };
        let reply = call_openai_chat_endpoint(&ep, &model, &messages, bearer, max_tokens, timeout)?;
        Ok((format!("ce://llm/qwen4-api ({model})"), reply))
    };

    let try_local = || -> Result<(String, String), String> {
        let ep = local_cell
            .as_ref()
            .map(|c| c.endpoint.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| cfg.local_endpoint.clone());
        if ep.is_empty() {
            return Err("No local Qwen 4 server discovered yet.".into());
        }
        let timeout = if system_override.is_some() { Some(10) } else { None };
        let reply = call_openai_chat_endpoint(&ep, &cfg.local_model, &messages, None, max_tokens, timeout)?;
        Ok(("ce://llm/qwen4-local".into(), reply))
    };

    // In `auto`: prefer live `ce://llm/qwen4-api` (fast 35B gateway) then fall back cleanly to local `ce://llm/qwen4-local`!
    let (backend, reply, used_live) = match mode {
        "local" => match try_local() {
            Ok((b, r)) => (b, r, true),
            Err(err) => (
                "ce://llm/qwen4-local (standby)".into(),
                format!(
                    "Local Qwen 4 is currently on standby ({err}).\n\n\
                     Quick fix: click 'Auto' or 'Retry' above to use ce://llm/qwen4-api, or try the 1-Click Website Builder right above — it works even 100% offline!\n\n\
                     Your message: \"{prompt}\""
                ),
                false,
            ),
        },
        "api" => match try_api() {
            Ok((b, r)) => (b, r, true),
            Err(err) => (
                "ce://llm/qwen4-api (standby)".into(),
                format!(
                    "Qwen 4 API is reconnecting ({err}). Click 'Retry' or check Wi-Fi in Step 1 above — or use the 1-Click Website Builder right away."
                ),
                false,
            ),
        },
        _ => {
            if let Ok((b, r)) = try_api() {
                (b, r, true)
            } else if let Ok((b, r)) = try_local() {
                (b, r, true)
            } else {
                (
                    "ce-os offline guide".into(),
                    format!(
                        "Qwen 4 is on standby until Wi-Fi or a local ce-net AI laptop connects — click 'Retry' once Wi-Fi is on!\n\n\
                         Good news: the 1-Click Website Builder right above works 100% offline right now. Type any shop or project idea and click 'Build & Host Website'!"
                    ),
                    false,
                )
            }
        }
    };

    (backend, reply, t0.elapsed().as_millis() as u64, used_live)
}

fn build_and_host_site(
    store: &MarketStore,
    self_port: u16,
    prompt: &str,
    explicit_title: Option<&str>,
    contact: Option<&str>,
) -> Result<(BuiltSiteMeta, u64), String> {
    let t0 = Instant::now();
    let clean_prompt = prompt.trim();
    if clean_prompt.is_empty() {
        return Err("Please describe the website you want to build (e.g. 'Build a website for Nairobi Solar Shop').".into());
    }

    let (title, slug) = extract_site_title_and_slug(clean_prompt, explicit_title);
    let site_sys = "You are Qwen 4 Website Builder on ce-os (ce-net). Output ONLY a single complete, self-contained, mobile-responsive HTML5 file (`<!doctype html>...</html>`) with inline CSS/JS and zero external CDN links (required for valid Cloudflare wildcard TLS hosting on https://<slug>.ce-net.com/ and offline ce://site/<slug>). Make it look crisp, modern, warm, and high-contrast with a clear hero, 3 feature/service cards, a direct M-Pesa/WhatsApp contact section, and a footer citing ce-net (lowercase).";
    let site_user_prompt = format!(
        "Build a complete single-file HTML5 website titled \"{title}\" (ce://site/{slug}) for this request: {clean_prompt}. Contact info: {}. Return ONLY the HTML code.",
        contact.unwrap_or("WhatsApp / M-Pesa / ce.comms")
    );

    let (backend, llm_out, _ms, used_live) =
        execute_qwen4_chat(store, self_port, &site_user_prompt, &[], Some("auto"), 2400, Some(site_sys));

    let (html, generator) = if used_live {
        if let Some(extracted) = extract_html_from_llm(&llm_out) {
            (extracted, format!("Qwen 4 ({backend})"))
        } else {
            (
                render_fallback_site_html(&title, &slug, clean_prompt, contact.unwrap_or("")),
                format!("ce-os Instant Builder (+ {backend})"),
            )
        }
    } else {
        (
            render_fallback_site_html(&title, &slug, clean_prompt, contact.unwrap_or("")),
            "ce-os Instant Offline Builder".into(),
        )
    };

    let html_sha256 = sha256_hex(html.as_bytes());
    let prof = store.load_profile();

    let _g = lock_or_recover(&store.sites_lock);
    let dir = store.sites_dir.join(&slug);
    fs::create_dir_all(&dir).map_err(|e| format!("failed to create site folder: {e}"))?;
    let index_path = dir.join("index.html");
    write_file_atomic(&index_path, html.as_bytes(), 0o644)
        .map_err(|e| format!("failed to write index.html: {e}"))?;

    let lan_ip = detect_lan_ip();
    let meta = BuiltSiteMeta {
        slug: slug.clone(),
        title,
        prompt: clean_prompt.to_string(),
        ce_uri: format!("ce://site/{slug}"),
        live_path: format!("/sites/{slug}/"),
        lan_url: format!("http://{lan_ip}:{self_port}/sites/{slug}/"),
        disk_path: index_path.display().to_string(),
        generator,
        created_unix: now_unix(),
        sha256: html_sha256,
        owner_handle: prof.owner_handle,
        owner_name: prof.owner_name,
        org: prof.org,
    };
    let meta_path = dir.join("site.json");
    let meta_raw = serde_json::to_string_pretty(&meta).unwrap_or_default();
    let _ = write_file_atomic(&meta_path, meta_raw.as_bytes(), 0o644);
    drop(_g);

    store.register_site_cell(&meta, self_port);
    // Publish to Cloudflare wildcard https://<slug>.ce-net.com/ with valid TLS via ce-deploy (best-effort when online)
    let deploy_url = if let Ok(out) = Command::new("/usr/local/bin/ce-deploy")
        .args([dir.to_str().unwrap_or("."), "--name", &slug, "--title", &meta.title, "--json"])
        .output()
    {
        if out.status.success() {
            serde_json::from_slice::<serde_json::Value>(&out.stdout)
                .ok()
                .and_then(|v| v["public_url"].as_str().map(String::from))
                .filter(|u| u.starts_with("https://"))
                .unwrap_or_else(|| meta.ce_uri.clone())
        } else {
            meta.ce_uri.clone()
        }
    } else {
        meta.ce_uri.clone()
    };
    announce_site_to_comms(store, self_port, &meta, &store.node_id, &deploy_url);
    Ok((meta, t0.elapsed().as_millis() as u64))
}

fn build_site_comms_payload(
    store: &MarketStore,
    meta: &BuiltSiteMeta,
    host_node_id: &str,
    live_url: &str,
) -> serde_json::Value {
    let prof = store.load_profile();
    let owner_handle = if meta.owner_handle.is_empty() {
        prof.owner_handle.clone()
    } else {
        meta.owner_handle.clone()
    };
    let owner_name = if meta.owner_name.is_empty() {
        prof.owner_name.clone()
    } else {
        meta.owner_name.clone()
    };
    let org = if meta.org.is_empty() {
        prof.org.clone()
    } else {
        meta.org.clone()
    };
    serde_json::json!({
        "cap": "ce://comms/sites.register",
        "slug": meta.slug,
        "title": meta.title,
        "ce_uri": meta.ce_uri,
        "access_url": meta.ce_uri,
        "resolved_endpoint": live_url,
        "live_url": live_url,
        "lan_url": live_url,
        "sha256": meta.sha256,
        "host_node_id": host_node_id,
        "source_node_id": store.node_id,
        "builder_handle": owner_handle,
        "builder_org": org,
        "host_owner_handle": owner_handle,
        "host_org": org,
        "owner_handle": owner_handle,
        "owner_name": owner_name,
        "org": org,
        "price_kes": prof.host_price_kes,
        "updated_unix": now_unix()
    })
}

fn announce_site_to_comms(
    store: &MarketStore,
    self_port: u16,
    meta: &BuiltSiteMeta,
    host_node_id: &str,
    live_url: &str,
) -> bool {
    let payload = build_site_comms_payload(store, meta, host_node_id, live_url);
    let (code, resp) = forward_comms_ce_call(store, self_port, &payload);
    code < 300 && resp.get("ok").and_then(|v| v.as_bool()).unwrap_or(true)
}

fn detect_ram_gb() -> u64 {
    if let Ok(mi) = fs::read_to_string("/proc/meminfo") {
        for line in mi.lines() {
            if line.starts_with("MemTotal:") {
                let kb = line.split_whitespace().nth(1).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                return ((kb + 524_288) / 1_048_576).max(1);
            }
        }
    }
    4
}

fn detect_gpu_summary() -> String {
    if let Ok(o) = Command::new("/usr/local/bin/ce-gpu-fabric").args(["probe", "--json"]).output() {
        if o.status.success() {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&o.stdout) {
                if let Some(model) = v.pointer("/devices/0/model").and_then(|m| m.as_str()) {
                    if !model.trim().is_empty() {
                        return model.trim().to_string();
                    }
                }
            }
        }
    }
    if Path::new("/dev/dri/renderD128").exists() {
        "Mesa / Vulkan DRI".into()
    } else {
        "Mesa / CPU Fabric".into()
    }
}

fn build_node_beacon_payload(store: &MarketStore, self_port: u16) -> serde_json::Value {
    let prof = store.load_profile();
    let lan_ip = detect_lan_ip();
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let ram_gb = detect_ram_gb();
    let gpu = detect_gpu_summary();
    let (local_qwen, api_qwen) = discover_qwen4_endpoints(store, self_port);
    let mut caps = vec!["ce://sites/host".to_string(), "ce://market".to_string()];
    if local_qwen.is_some() {
        caps.push("ce://llm/qwen4-local".to_string());
    }
    if api_qwen.is_some() {
        caps.push("ce://llm/qwen4-api".to_string());
    }
    serde_json::json!({
        "cap": "ce://comms/nodes.register",
        "node_id": store.node_id,
        "hostname": detect_hostname(),
        "owner_handle": prof.owner_handle,
        "owner_name": prof.owner_name,
        "org": prof.org,
        "location": prof.location,
        "mpesa": prof.mpesa,
        "cpu_cores": cores,
        "ram_gb": ram_gb,
        "gpu": gpu,
        "capabilities": caps,
        "mesh_ip": lan_ip,
        "host_price_kes": prof.host_price_kes,
        "host_endpoint": format!("http://{lan_ip}:{self_port}"),
        "online": true,
        "last_seen": now_unix()
    })
}

fn send_mesh_beacon(store: &MarketStore, self_port: u16) -> BeaconState {
    let payload = build_node_beacon_payload(store, self_port);
    let endpoint = payload
        .get("host_endpoint")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let (code, resp) = forward_comms_ce_call(store, self_port, &payload);
    let ok = code < 300 && resp.get("ok").and_then(|v| v.as_bool()).unwrap_or(true);
    let status = if ok {
        "registered in ce://comms/nodes".to_string()
    } else {
        let err = resp.get("error").and_then(|v| v.as_str()).unwrap_or("standby");
        format!("standby ({code}: {err})")
    };
    let st = BeaconState {
        last_ok: ok,
        last_unix: now_unix(),
        last_status: status,
        last_endpoint: endpoint,
    };
    *lock_or_recover(&store.beacon_state) = st.clone();
    st
}

fn spawn_mesh_beacon_thread(store: Arc<MarketStore>, self_port: u16) {
    thread::spawn(move || {
        // Brief 1s settle (CES-1 compliant) then immediate startup registration + 60s heartbeat
        thread::sleep(Duration::from_secs(1));
        loop {
            let _ = send_mesh_beacon(&store, self_port);
            thread::sleep(Duration::from_secs(60));
        }
    });
}

fn fetch_mesh_fleet(store: &MarketStore, self_port: u16) -> serde_json::Value {
    let mut local_node = build_node_beacon_payload(store, self_port);
    if let Some(obj) = local_node.as_object_mut() {
        obj.remove("cap");
        obj.insert("is_self".into(), serde_json::Value::Bool(true));
        obj.insert("online".into(), serde_json::Value::Bool(true));
    }

    let (ncode, nresp) = forward_comms_ce_call(store, self_port, &serde_json::json!({ "cap": "ce://comms/nodes" }));
    let mut nodes: Vec<serde_json::Value> = Vec::new();
    let mut seen_ids: Vec<String> = Vec::new();
    if ncode < 300 {
        let arr = nresp
            .get("nodes")
            .and_then(|v| v.as_array())
            .or_else(|| nresp.as_array());
        if let Some(list) = arr {
            for item in list {
                let mut n = item.clone();
                let nid = n.get("node_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let is_self = !nid.is_empty() && nid == store.node_id;
                if let Some(obj) = n.as_object_mut() {
                    obj.insert("is_self".into(), serde_json::Value::Bool(is_self));
                }
                if !nid.is_empty() {
                    seen_ids.push(nid);
                }
                nodes.push(n);
            }
        }
    }
    if !seen_ids.iter().any(|id| id == &store.node_id) {
        nodes.insert(0, local_node);
    }

    let (scode, sresp) = forward_comms_ce_call(store, self_port, &serde_json::json!({ "cap": "ce://comms/sites" }));
    let mut mesh_sites: Vec<serde_json::Value> = Vec::new();
    let mut seen_sites: Vec<String> = Vec::new();
    if scode < 300 {
        let arr = sresp
            .get("sites")
            .and_then(|v| v.as_array())
            .or_else(|| sresp.as_array());
        if let Some(list) = arr {
            for s in list {
                let key = format!(
                    "{}@{}",
                    s.get("slug").and_then(|v| v.as_str()).unwrap_or(""),
                    s.get("host_node_id").and_then(|v| v.as_str()).unwrap_or("")
                );
                seen_sites.push(key);
                mesh_sites.push(s.clone());
            }
        }
    }
    let prof = store.load_profile();
    for local_site in store.list_sites(self_port) {
        let key = format!("{}@{}", local_site.slug, store.node_id);
        if !seen_sites.iter().any(|k| k == &key) {
            mesh_sites.push(serde_json::json!({
                "slug": local_site.slug,
                "title": local_site.title,
                "ce_uri": local_site.ce_uri,
                "live_url": local_site.lan_url,
                "live_path": local_site.live_path,
                "sha256": local_site.sha256,
                "host_node_id": store.node_id,
                "owner_handle": if local_site.owner_handle.is_empty() { prof.owner_handle.clone() } else { local_site.owner_handle },
                "owner_name": if local_site.owner_name.is_empty() { prof.owner_name.clone() } else { local_site.owner_name },
                "org": if local_site.org.is_empty() { prof.org.clone() } else { local_site.org },
                "updated_unix": local_site.created_unix
            }));
        }
    }

    let beacon = lock_or_recover(&store.beacon_state).clone();
    serde_json::json!({
        "ok": true,
        "self_node_id": store.node_id,
        "nodes_count": nodes.len(),
        "sites_count": mesh_sites.len(),
        "nodes": nodes,
        "sites": mesh_sites,
        "beacon": beacon,
        "comms_nodes_live": ncode < 300,
        "comms_sites_live": scode < 300
    })
}

fn verify_mesh_receive_token(store: &MarketStore, req_token: Option<&str>) -> Result<(), (u16, String)> {
    let provided = req_token.unwrap_or("").trim();
    if provided.is_empty() {
        return Err((401, "Missing ce-cap or shared mesh token (pass Authorization: Bearer <token> or X-CE-Cap-Token)".into()));
    }
    let expected = store.effective_mesh_token();
    if !expected.is_empty() {
        if ct_eq(provided.as_bytes(), expected.as_bytes()) {
            return Ok(());
        }
        return Err((403, "Invalid ce-cap or mesh hosting token".into()));
    }
    // No static local token set: require valid ce-cap v1 capability token prefix & length
    if provided.starts_with("cecap1")
        && provided.len() >= 16
        && provided.bytes().all(|b| b.is_ascii_graphic())
    {
        return Ok(());
    }
    Err((403, "Rejected hosting token (configure mesh_token in Step 1 Profile or present cecap1... token)".into()))
}

fn receive_remote_site(
    store: &MarketStore,
    self_port: u16,
    req_token: Option<&str>,
    payload: &serde_json::Value,
) -> (u16, serde_json::Value) {
    if let Err((code, msg)) = verify_mesh_receive_token(store, req_token) {
        return (code, serde_json::json!({ "ok": false, "error": msg }));
    }
    let slug = payload.get("slug").and_then(|v| v.as_str()).unwrap_or("").trim();
    if !is_valid_slug(slug) {
        return (400, serde_json::json!({ "ok": false, "error": "Invalid site slug (must be lowercase a-z, 0-9, hyphens, max 48 chars)" }));
    }
    let html = payload.get("html").and_then(|v| v.as_str()).unwrap_or("");
    if html.trim().is_empty() {
        return (400, serde_json::json!({ "ok": false, "error": "Empty HTML payload" }));
    }
    if html.len() > MAX_REMOTE_SITE_BYTES {
        return (
            413,
            serde_json::json!({
                "ok": false,
                "error": format!("Site HTML exceeds 512 KiB hosting cap ({} bytes > {} bytes)", html.len(), MAX_REMOTE_SITE_BYTES)
            }),
        );
    }
    let actual_sha = sha256_hex(html.as_bytes());
    if let Some(claimed_sha) = payload.get("sha256").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
        if !claimed_sha.trim().eq_ignore_ascii_case(&actual_sha) {
            return (
                400,
                serde_json::json!({
                    "ok": false,
                    "error": "SHA-256 checksum mismatch on received HTML",
                    "expected_sha256": claimed_sha,
                    "actual_sha256": actual_sha
                }),
            );
        }
    }

    let title = payload
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(80).collect::<String>())
        .unwrap_or_else(|| title_case_slug(slug));
    let prompt = payload
        .get("prompt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .chars()
        .take(240)
        .collect::<String>();
    let source_node = payload
        .get("source_node_id")
        .and_then(|v| v.as_str())
        .unwrap_or("peer-laptop")
        .to_string();
    let owner_handle = payload.get("owner_handle").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let owner_name = payload.get("owner_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let org = payload.get("org").and_then(|v| v.as_str()).unwrap_or("").to_string();

    let _g = lock_or_recover(&store.sites_lock);
    let dir = store.sites_dir.join(slug);
    if let Err(e) = fs::create_dir_all(&dir) {
        let code = if is_enospc_error(&e.to_string()) { 507 } else { 500 };
        return (code, serde_json::json!({ "ok": false, "error": format!("mkdir failed: {e}") }));
    }
    let index_path = dir.join("index.html");
    if let Err(e) = write_file_atomic(&index_path, html.as_bytes(), 0o644) {
        let code = if is_enospc_error(&e.to_string()) { 507 } else { 500 };
        return (code, serde_json::json!({ "ok": false, "error": format!("atomic write failed: {e}") }));
    }

    let lan_ip = detect_lan_ip();
    let live_url = format!("http://{lan_ip}:{self_port}/sites/{slug}/");
    let meta = BuiltSiteMeta {
        slug: slug.to_string(),
        title,
        prompt,
        ce_uri: format!("ce://site/{slug}"),
        live_path: format!("/sites/{slug}/"),
        lan_url: live_url.clone(),
        disk_path: index_path.display().to_string(),
        generator: format!("ce-net remote host (from {source_node})"),
        created_unix: now_unix(),
        sha256: actual_sha.clone(),
        owner_handle,
        owner_name,
        org,
    };
    let meta_raw = serde_json::to_string_pretty(&meta).unwrap_or_default();
    let _ = write_file_atomic(&dir.join("site.json"), meta_raw.as_bytes(), 0o644);
    drop(_g);

    store.register_site_cell(&meta, self_port);
    let comms_registered = announce_site_to_comms(store, self_port, &meta, &store.node_id, &live_url);

    (
        200,
        serde_json::json!({
            "ok": true,
            "slug": meta.slug,
            "title": meta.title,
            "ce_uri": meta.ce_uri,
            "live_path": meta.live_path,
            "lan_url": meta.lan_url,
            "disk_path": meta.disk_path,
            "sha256": actual_sha,
            "bytes": html.len(),
            "host_node_id": store.node_id,
            "comms_registered": comms_registered
        }),
    )
}

fn deploy_site_remote(
    store: &MarketStore,
    self_port: u16,
    payload: &serde_json::Value,
) -> (u16, serde_json::Value) {
    let slug = payload.get("slug").and_then(|v| v.as_str()).unwrap_or("").trim();
    if !is_valid_slug(slug) {
        return (400, serde_json::json!({ "ok": false, "error": "Invalid site slug" }));
    }
    let target_ep = payload
        .get("target_endpoint")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .trim_end_matches('/');
    if target_ep.is_empty() || !is_safe_endpoint(target_ep) {
        return (400, serde_json::json!({ "ok": false, "error": "Invalid or unsafe target peer endpoint" }));
    }
    let dir = store.sites_dir.join(slug);
    let index_path = dir.join("index.html");
    let Ok(html_bytes) = fs::read(&index_path) else {
        return (404, serde_json::json!({ "ok": false, "error": format!("Site '{slug}' not found locally in ~/Sites") }));
    };
    if html_bytes.len() > MAX_REMOTE_SITE_BYTES {
        return (413, serde_json::json!({ "ok": false, "error": "Local site exceeds 512 KiB remote hosting cap" }));
    }
    let html_str = String::from_utf8_lossy(&html_bytes).into_owned();
    let expected_sha = sha256_hex(html_str.as_bytes());
    let local_meta = fs::read_to_string(dir.join("site.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<BuiltSiteMeta>(&s).ok());
    let prof = store.load_profile();
    let title = local_meta
        .as_ref()
        .map(|m| m.title.clone())
        .unwrap_or_else(|| title_case_slug(slug));
    let prompt = local_meta.as_ref().map(|m| m.prompt.clone()).unwrap_or_default();

    let token_override = payload
        .get("token")
        .or_else(|| payload.get("mesh_token"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let eff_token = if !token_override.is_empty() {
        token_override.to_string()
    } else {
        store.effective_mesh_token()
    };
    let bearer = if eff_token.is_empty() {
        None
    } else {
        Some(eff_token.as_str())
    };

    let push_body = serde_json::json!({
        "slug": slug,
        "title": title,
        "prompt": prompt,
        "html": html_str,
        "sha256": expected_sha,
        "source_node_id": store.node_id,
        "owner_handle": prof.owner_handle,
        "owner_name": prof.owner_name,
        "org": prof.org
    });
    let receive_url = format!("{target_ep}/api/site/receive");
    match post_json_ureq_timeout(&receive_url, &push_body, bearer, Some(15)) {
        Ok((code, receipt)) => {
            if code >= 300 || !receipt.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                return (
                    if code == 401 || code == 403 || code == 413 { code } else { 502 },
                    serde_json::json!({
                        "ok": false,
                        "error": format!("Peer laptop rejected deploy (HTTP {code}): {}", receipt.get("error").and_then(|v| v.as_str()).unwrap_or("unknown")),
                        "peer_response": receipt
                    }),
                );
            }
            let got_sha = receipt.get("sha256").and_then(|v| v.as_str()).unwrap_or("");
            if !got_sha.eq_ignore_ascii_case(&expected_sha) {
                return (
                    502,
                    serde_json::json!({
                        "ok": false,
                        "error": "SHA-256 verification failed on peer laptop receipt!",
                        "expected_sha256": expected_sha,
                        "received_sha256": got_sha
                    }),
                );
            }
            let host_node_id = receipt
                .get("host_node_id")
                .and_then(|v| v.as_str())
                .or_else(|| payload.get("target_node_id").and_then(|v| v.as_str()))
                .unwrap_or("peer-laptop")
                .to_string();
            let remote_url = receipt
                .get("lan_url")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("{target_ep}/sites/{slug}/"));
            let announce_meta = BuiltSiteMeta {
                slug: slug.to_string(),
                title: title.clone(),
                prompt,
                ce_uri: format!("ce://site/{slug}"),
                live_path: format!("/sites/{slug}/"),
                lan_url: remote_url.clone(),
                disk_path: index_path.display().to_string(),
                generator: format!("remote-hosted on {host_node_id}"),
                created_unix: now_unix(),
                sha256: expected_sha.clone(),
                owner_handle: prof.owner_handle,
                owner_name: prof.owner_name,
                org: prof.org,
            };
            let comms_announced = announce_site_to_comms(store, self_port, &announce_meta, &host_node_id, &remote_url);
            (
                200,
                serde_json::json!({
                    "ok": true,
                    "slug": slug,
                    "title": title,
                    "ce_uri": format!("ce://site/{slug}"),
                    "sha256": expected_sha,
                    "verified_sha256": true,
                    "target_endpoint": target_ep,
                    "host_node_id": host_node_id,
                    "remote_url": remote_url,
                    "comms_announced": comms_announced,
                    "receipt": receipt
                }),
            )
        }
        Err(e) => (
            502,
            serde_json::json!({
                "ok": false,
                "error": format!("Could not reach peer laptop at {receive_url}: {e}")
            }),
        ),
    }
}

fn serve_built_site(store: &MarketStore, path: &str) -> Option<(&'static str, Vec<u8>)> {
    let rest = path.strip_prefix("/sites/")?;
    let mut parts = rest.splitn(2, '/');
    let slug = parts.next().unwrap_or("");
    if !is_valid_slug(slug) {
        return None;
    }
    let rel = parts.next().unwrap_or("").trim_start_matches('/');
    let rel_file = if rel.is_empty() { "index.html" } else { rel };
    if rel_file.contains("..") || rel_file.contains('\\') {
        return None;
    }
    let site_root = fs::canonicalize(store.sites_dir.join(slug)).ok()?;
    let target = fs::canonicalize(site_root.join(rel_file)).ok()?;
    if !target.starts_with(&site_root) || !target.is_file() {
        return None;
    }
    let bytes = fs::read(&target).ok()?;
    let ctype = match target.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" => "application/javascript; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "json" => "application/json",
        _ => "application/octet-stream",
    };
    Some((ctype, bytes))
}

fn probe_network_status(store: &MarketStore) -> serde_json::Value {
    let lan_ip = detect_lan_ip();
    let mut active_ifaces = Vec::new();
    if let Ok(rd) = fs::read_dir("/sys/class/net") {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name == "lo" {
                continue;
            }
            let state = fs::read_to_string(ent.path().join("operstate"))
                .unwrap_or_default()
                .trim()
                .to_string();
            if state == "up" {
                active_ifaces.push(name);
            }
        }
    }
    let mesh_ready = fs::read_to_string("/run/ce-os/mesh-ready.json")
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
    let mesh_status = mesh_ready
        .as_ref()
        .and_then(|v| v.get("status").and_then(|s| s.as_str()))
        .unwrap_or("sovereign-local");
    let cell_count = store.list_registry().len();
    let connected = !active_ifaces.is_empty() || lan_ip != "127.0.0.1";
    serde_json::json!({
        "connected": connected,
        "lan_ip": lan_ip,
        "interfaces": active_ifaces,
        "mesh_status": mesh_status,
        "cells_discovered": cell_count,
        "label": if connected {
            format!("Connected ({lan_ip}) · {cell_count} ce:// cells")
        } else {
            format!("Offline Local Mode · {cell_count} ce:// cells ready")
        }
    })
}

fn probe_games_status() -> serde_json::Value {
    let home = env::var("HOME").unwrap_or_else(|_| "/home/user".into());
    let games = ["emberwild", "emberwild-kingdoms", "spacegame", "grid-game"];
    let mut map = serde_json::Map::new();
    for g in games {
        let bin_exists = Path::new(&format!("/usr/local/bin/{g}")).is_file()
            || Path::new(&format!("/usr/bin/{g}")).is_file();
        let mod_dir = format!("{home}/Games/{g}");
        let mod_exists = Path::new(&mod_dir).is_dir();
        map.insert(
            g.to_string(),
            serde_json::json!({
                "installed": bin_exists,
                "mod_workspace": mod_exists,
                "mod_dir": mod_dir,
            }),
        );
    }
    let has_vulkan = Path::new("/usr/share/vulkan/icd.d").is_dir();
    let has_dri = Path::new("/dev/dri/renderD128").exists();
    serde_json::json!({
        "games": map,
        "vulkan_ready": has_vulkan,
        "dri_render": has_dri,
    })
}

fn detect_ac_power_online() -> (bool, String) {
    if let Ok(rd) = fs::read_dir("/sys/class/power_supply") {
        let mut saw_supply = false;
        for ent in rd.flatten() {
            let p = ent.path();
            let kind = fs::read_to_string(p.join("type")).unwrap_or_default();
            if kind.trim().eq_ignore_ascii_case("Mains") || kind.trim().eq_ignore_ascii_case("USB") {
                saw_supply = true;
                let online = fs::read_to_string(p.join("online")).unwrap_or_default();
                if online.trim() == "1" {
                    return (true, "AC Plugged In (Ready)".into());
                }
            }
        }
        if saw_supply {
            return (false, "On Battery (Eco Pause)".into());
        }
    }
    (true, "AC Power Ready".into())
}

fn probe_compute_earnings(store: &MarketStore, self_port: u16) -> serde_json::Value {
    let cores = std::thread::available_parallelism().map(|n| n.get() as u64).unwrap_or(2);
    let ram_gb = detect_ram_gb();
    let gpu = detect_gpu_summary();
    let gpu_ready = Path::new("/dev/dri/renderD128").exists() || Path::new("/usr/share/vulkan/icd.d").is_dir();
    let (fallback_ac_online, fallback_power_label) = detect_ac_power_online();
    let thermal = thermal_gate::check_local_thermal_admission();
    let ac_online = thermal.ac_online.unwrap_or(fallback_ac_online);
    let admit_compute = thermal.admit_compute && ac_online;
    let thermal_paused = !admit_compute;
    let power_label = if thermal.present && !thermal.admit_compute {
        if thermal.battery_conserve_active {
            "BatteryConserve Pause (AC Lost / Discharging)".to_string()
        } else if thermal.power_budget_exceeded {
            "Wattage Budget Pause".to_string()
        } else {
            format!("Thermal Pause ({})", thermal.level)
        }
    } else {
        fallback_power_label
    };
    let pool_cell = discover_ce_capability(
        &store.registry_dir,
        &["ce://compute/pool", "ce://compute-worker", "compute.worker", "ce://gpu-pool"],
        Some(self_port),
    );
    // Honest conservative KES/day estimate scaled from real CPU cores, RAM GiB, and GPU/Vulkan capability
    let base_kes_day = (cores.min(16) * 8) + (ram_gb.min(32) * 3) + if gpu_ready { 45 } else { 0 };
    let est_kes_day = base_kes_day.clamp(60, 480);
    let active_kes_day = if admit_compute { est_kes_day } else { 0 };
    let est_kes_month = est_kes_day * 30;
    serde_json::json!({
        "ok": true,
        "ce_uri": "ce://compute/pool",
        "cpu_cores": cores,
        "ram_gb": ram_gb,
        "gpu": gpu,
        "gpu_ready": gpu_ready,
        "ac_power": ac_online,
        "power_label": power_label,
        "admit_compute": admit_compute,
        "thermal_paused": thermal_paused,
        "thermal_level": thermal.level,
        "max_temp_c": thermal.max_temp_c,
        "battery_conserve_active": thermal.battery_conserve_active,
        "battery_pct": thermal.battery_pct,
        "watts_now": thermal.watts_now,
        "thermal_reason": thermal.reason,
        "est_kes_per_day": est_kes_day,
        "active_kes_per_day": active_kes_day,
        "est_kes_per_month": est_kes_month,
        "pool_connected": pool_cell.is_some(),
        "pool_source": pool_cell.map(|c| c.source).unwrap_or_else(|| "ready on ce://compute/pool".into()),
        "settlement": "M-Pesa / ce.comms capability payout"
    })
}

fn unified_dashboard_search(store: &MarketStore, self_port: u16, query: &str) -> serde_json::Value {
    let q = query.trim();
    let ql = q.to_lowercase();
    let all_items = store.list();
    let apps: Vec<MarketItem> = if q.is_empty() {
        Vec::new()
    } else {
        catalog::filter_catalog(&all_items, q, None, false)
            .into_iter()
            .take(8)
            .collect()
    };
    let fleet = fetch_mesh_fleet(store, self_port);
    let nodes: Vec<serde_json::Value> = fleet
        .get("nodes")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter(|n| {
                    if ql.is_empty() {
                        return false;
                    }
                    let hay = format!(
                        "{} {} {} {} {} {}",
                        n.get("owner_name").and_then(|v| v.as_str()).unwrap_or(""),
                        n.get("owner_handle").and_then(|v| v.as_str()).unwrap_or(""),
                        n.get("org").and_then(|v| v.as_str()).unwrap_or(""),
                        n.get("location").and_then(|v| v.as_str()).unwrap_or(""),
                        n.get("hostname").and_then(|v| v.as_str()).unwrap_or(""),
                        n.get("node_id").and_then(|v| v.as_str()).unwrap_or(""),
                    )
                    .to_lowercase();
                    ql.split_whitespace().all(|tok| hay.contains(tok))
                })
                .take(6)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let sites: Vec<serde_json::Value> = fleet
        .get("sites")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter(|s| {
                    if ql.is_empty() {
                        return false;
                    }
                    let hay = format!(
                        "{} {} {} {} {} {}",
                        s.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                        s.get("slug").and_then(|v| v.as_str()).unwrap_or(""),
                        s.get("ce_uri").and_then(|v| v.as_str()).unwrap_or(""),
                        s.get("owner_name").and_then(|v| v.as_str()).unwrap_or(""),
                        s.get("org").and_then(|v| v.as_str()).unwrap_or(""),
                        s.get("host_node_id").and_then(|v| v.as_str()).unwrap_or(""),
                    )
                    .to_lowercase();
                    ql.split_whitespace().all(|tok| hay.contains(tok))
                })
                .take(6)
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    serde_json::json!({
        "ok": true,
        "query": q,
        "apps": apps,
        "nodes": nodes,
        "sites": sites
    })
}

fn probe_live_specs() -> serde_json::Value {
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let load_1m = fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|s| s.split_whitespace().next().and_then(|v| v.parse::<f64>().ok()))
        .unwrap_or(0.0);
    let mut mem_total_mb = 0u64;
    let mut mem_avail_mb = 0u64;
    if let Ok(mi) = fs::read_to_string("/proc/meminfo") {
        for line in mi.lines() {
            if line.starts_with("MemTotal:") {
                mem_total_mb = line.split_whitespace().nth(1).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) / 1024;
            } else if line.starts_with("MemAvailable:") {
                mem_avail_mb = line.split_whitespace().nth(1).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) / 1024;
            }
        }
    }
    let gpu_probe = Command::new("/usr/local/bin/ce-gpu-fabric")
        .args(["probe", "--json"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok());
    let bwrap_status = fs::read_to_string("/run/ce-os/bwrap-status.json")
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .unwrap_or_else(|| {
            let exists = Path::new("/usr/bin/bwrap").is_file();
            serde_json::json!({ "available": exists, "path": if exists { "/usr/bin/bwrap" } else { "" } })
        });
    let active_skin = fs::read_to_string("/etc/ce-os/default-skin")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "foreman-observatory".to_string());
    let install_mode = fs::read_to_string("/proc/cmdline")
        .map(|c| c.contains("ceinstall=1") || c.contains("ce.mode=install"))
        .unwrap_or(false);

    serde_json::json!({
        "cpu_cores": cores,
        "load_1m": load_1m,
        "ram_used_mb": mem_total_mb.saturating_sub(mem_avail_mb),
        "ram_total_mb": mem_total_mb,
        "gpu_fabric": gpu_probe,
        "bwrap": bwrap_status,
        "active_skin": active_skin,
        "install_mode": install_mode,
        "skins": [
            "foreman-observatory",
            "obsidian-glass",
            "nairobi-solar",
            "nordic-mono",
            "defab-tactical",
            "shop-host",
            "school-studio"
        ]
    })
}

fn canonical_observatory_tokens() -> serde_json::Value {
    serde_json::json!({
        "schema": "ce.design.tokens/v1",
        "source_css": "https://design.ce-net.com/v1/tokens.css",
        "default_theme": "dark",
        "default_skin": "foreman-observatory",
        "dark": {
            "ground": "#070807",
            "surface": "#0d0f0d",
            "well": "#141614",
            "raise": "#1c1f1c",
            "panel": "rgba(10,12,10,.78)",
            "ink": "#f2f3ef",
            "ink_2": "#8a8f87",
            "ink_3": "#5d625b",
            "acc": "#f5a524",
            "acc_hi": "#ffc35a",
            "acc_ink": "#130d00",
            "live": "#9bd16b",
            "bad": "#ef4444"
        },
        "typography": {
            "display": "Michroma",
            "body": "Geist",
            "mono": "JetBrains Mono"
        },
        "shape": { "radius_card_px": 3, "radius_pill_px": 2, "corner_tick_px": 8 }
    })
}

fn render_html(store: &MarketStore) -> String {
    let mesh_ready = fs::read_to_string("/run/ce-os/mesh-ready.json")
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
    let mesh_status = mesh_ready
        .as_ref()
        .and_then(|v| v.get("status").and_then(|s| s.as_str()))
        .unwrap_or("sovereign-local");
    let install_mode = fs::read_to_string("/proc/cmdline")
        .map(|c| c.contains("ceinstall=1") || c.contains("ce.mode=install"))
        .unwrap_or(false);

    format!(
        r##"<!doctype html>
<html lang="en" data-skin="foreman-observatory">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<meta name="theme-color" content="#070807" />
<title>ce-os — ce-net Dark Observatory</title>
<style>
  :root {{
    color-scheme:dark;
    --ground:#070807; --surface:#0d0f0d; --well:#141614; --raise:#1c1f1c;
    --panel:rgba(10,12,10,.88); --ink:#f2f3ef; --ink-2:#9aa097; --ink-3:#686e66;
    --line:rgba(255,255,255,.10); --line-2:rgba(255,255,255,.16);
    --acc:#f5a524; --acc-hi:#ffc35a; --acc-ink:#130d00; --acc-soft:rgba(245,165,36,.14);
    --live:#9bd16b; --live-soft:rgba(155,209,107,.12); --bad:#ef4444; --r:3px; --r-sm:2px; --tick:8px;
    --disp:Geist,Inter,system-ui,sans-serif;
    --sans:Geist,Inter,"Noto Sans",system-ui,-apple-system,sans-serif;
    --mono:"JetBrains Mono","Geist Mono","DejaVu Sans Mono",ui-monospace,monospace;
  }}
  html[data-skin="nairobi-solar"] {{ --ground:#faf7f0; --surface:#ffffff; --well:#f3ede0; --raise:#e8dfc9; --ink:#171510; --ink-2:#5c5649; --ink-3:#7a7264; --line:rgba(23,21,16,.14); --acc:#d97706; --acc-ink:#ffffff; --live:#15803d; }}
  html[data-skin="nordic-mono"] {{ --ground:#f4f4f2; --surface:#ffffff; --well:#ebebea; --raise:#dfdfd9; --ink:#111111; --ink-2:#555555; --ink-3:#737373; --line:rgba(17,17,17,.14); --acc:#111111; --acc-ink:#ffffff; --live:#2f7d32; }}
  html[data-skin="obsidian-glass"] {{ --ground:#070913; --surface:#111827; --well:#1a2338; --raise:#23304c; --acc:#38bdf8; --acc-ink:#070913; --live:#34d399; }}
  html[data-skin="defab-tactical"] {{ --ground:#080d0a; --surface:#101914; --well:#16241c; --raise:#1d3025; --acc:#22c55e; --acc-ink:#080d0a; --live:#22c55e; }}
  * {{ box-sizing:border-box; }}
  html,body {{ height:100%; }}
  body {{ margin:0; font:400 13.5px/1.48 var(--sans); background:var(--ground); color:var(--ink); display:grid; grid-template-columns:66px 1fr; overflow-x:hidden; }}
  aside.rail {{ background:var(--surface); border-right:1px solid var(--line); display:flex; flex-direction:column; align-items:center; padding:10px 6px; gap:7px; position:sticky; top:0; height:100vh; }}
  .ce-mark {{ width:44px; height:32px; display:grid; place-items:center; background:var(--acc); color:var(--acc-ink); font:800 14px var(--mono); border-radius:var(--r-sm); letter-spacing:.04em; text-decoration:none; }}
  .rail-btn {{ width:50px; padding:8px 2px; border:1px solid var(--line); border-radius:var(--r-sm); background:var(--well); color:var(--ink-2); font:600 9px var(--mono); letter-spacing:.08em; text-transform:uppercase; cursor:pointer; text-align:center; text-decoration:none; transition:border-color .12s,color .12s,background .12s; }}
  .rail-btn:hover {{ border-color:var(--acc); color:var(--ink); }}
  .rail-btn.active {{ border-color:var(--acc); color:var(--acc); background:var(--acc-soft); }}
  .rail-spacer {{ flex:1; }}
  .shell {{ display:flex; flex-direction:column; min-width:0; min-height:100vh; }}
  header {{ display:flex; flex-wrap:wrap; align-items:center; justify-content:space-between; gap:10px; padding:10px 20px; border-bottom:1px solid var(--line); background:var(--panel); position:sticky; top:0; z-index:20; }}
  .brand {{ font:700 14px var(--mono); letter-spacing:.05em; display:flex; align-items:center; gap:8px; }}
  .brand .net {{ color:var(--ink); }}
  .brand .sep {{ color:var(--ink-3); }}
  .brand .acc {{ color:var(--acc); }}
  /* Top-Bar Unified Global Search */
  .global-search {{ position:relative; flex:1; max-width:520px; min-width:240px; }}
  .global-search input {{ padding:7px 12px; font-size:12.5px; background:var(--well); border-color:rgba(245,165,36,.35); }}
  .global-search input:focus {{ border-color:var(--acc); background:var(--ground); }}
  .gsearch-drop {{ position:absolute; left:0; right:0; top:calc(100% + 5px); background:var(--surface); border:1px solid var(--acc); border-radius:var(--r); padding:10px; z-index:80; display:none; flex-direction:column; gap:8px; max-height:420px; overflow-y:auto; box-shadow:0 12px 32px rgba(0,0,0,.78); }}
  .gsearch-drop.open {{ display:flex; }}
  .gsearch-item {{ display:flex; align-items:center; justify-content:space-between; gap:8px; padding:7px 9px; border-radius:var(--r-sm); background:var(--well); border:1px solid var(--line); cursor:pointer; text-decoration:none; color:var(--ink); }}
  .gsearch-item:hover {{ border-color:var(--acc); }}
  .dash-grid {{ display:grid; grid-template-columns:repeat(4,1fr); gap:11px; }}
  .dash-card.span-wide {{ grid-column:span 2; }}
  @media (max-width: 1480px) {{ .dash-grid {{ grid-template-columns:repeat(3,1fr); }} .dash-card.span-wide {{ grid-column:1 / -1; }} }}
  @media (max-width: 980px) {{ .dash-grid {{ grid-template-columns:1fr; }} .dash-card.span-wide {{ grid-column:auto; }} }}
  .dash-card {{ background:var(--well); border:1px solid var(--line); border-radius:var(--r); padding:14px 15px; display:flex; flex-direction:column; gap:7px; cursor:pointer; color:inherit; text-decoration:none; transition:border-color .15s,transform .12s; }}
  .dash-card:hover {{ border-color:var(--acc); transform:translateY(-1px); }}
  .dash-card.hi-amber {{ border-color:rgba(245,165,36,.44); background:linear-gradient(155deg, rgba(245,165,36,.07), var(--well) 52%); }}
  .dash-card.hi-live {{ border-color:rgba(155,209,107,.38); }}
  .dash-card h3 {{ margin:0; font:600 15px var(--sans); color:var(--ink); display:flex; align-items:center; justify-content:space-between; gap:8px; }}
  .dash-mini-btns {{ display:flex; flex-wrap:wrap; gap:5px; margin-top:2px; }}
  .dash-mini-btns button,.dash-mini-btns .btn {{ padding:4px 8px; font-size:10px; }}
  .strip {{ display:flex; flex-wrap:wrap; align-items:center; gap:6px; font:500 10.5px var(--mono); }}
  .pill {{ display:inline-flex; align-items:center; gap:6px; padding:4px 8px; border-radius:var(--r-sm); border:1px solid var(--line); background:var(--well); color:var(--ink-2); font-variant-numeric:tabular-nums; }}
  .pill.live {{ color:var(--live); border-color:rgba(155,209,107,.4); }}
  .pill.acc {{ color:var(--acc); border-color:rgba(245,165,36,.45); }}
  .dot {{ width:6px; height:6px; border-radius:50%; background:var(--live); flex-shrink:0; }}
  main {{ padding:16px 24px 28px; display:flex; flex-direction:column; gap:14px; max-width:1680px; width:100%; margin:0 auto; flex:1; }}
  .view-section {{ display:none; flex-direction:column; gap:14px; }}
  .view-section.active {{ display:flex; flex:1; }}
  .panel {{ position:relative; background:var(--surface); border:1px solid var(--line); border-radius:var(--r); padding:14px 16px; }}
  .panel.ticks::before,.panel.ticks::after {{ content:""; position:absolute; width:var(--tick); height:var(--tick); border:1px solid var(--acc); pointer-events:none; }}
  .panel.ticks::before {{ left:-1px; top:-1px; border-right:0; border-bottom:0; }}
  .panel.ticks::after {{ right:-1px; bottom:-1px; border-left:0; border-top:0; }}
  .hdr {{ display:flex; flex-wrap:wrap; align-items:center; justify-content:space-between; gap:10px; padding-bottom:10px; margin-bottom:12px; border-bottom:1px solid var(--line); font:600 10.5px var(--mono); letter-spacing:.08em; color:var(--ink-2); }}
  /* Visual 3-Step Getting Started Tutorial */
  .tut-panel {{ border-color:rgba(245,165,36,.42); background:linear-gradient(135deg, rgba(245,165,36,.06), rgba(13,15,13,.98) 45%); }}
  .tut-grid {{ display:grid; grid-template-columns:repeat(3,1fr); gap:12px; }}
  .tut-step {{ background:var(--well); border:1px solid var(--line); border-radius:var(--r); padding:14px; display:flex; flex-direction:column; gap:8px; }}
  .tut-step.done-step {{ border-color:rgba(155,209,107,.38); }}
  .tut-step.accent-step {{ border-color:rgba(245,165,36,.45); }}
  .step-num {{ display:inline-flex; align-items:center; gap:7px; font:700 11px var(--mono); color:var(--acc); }}
  .step-badge {{ display:inline-grid; place-items:center; width:22px; height:22px; border-radius:2px; background:var(--acc); color:var(--acc-ink); font:800 12px var(--mono); }}
  .tut-step h3 {{ margin:0; font:600 15px var(--sans); color:var(--ink); }}
  .tut-step p {{ margin:0; font-size:12.5px; color:var(--ink-2); flex:1; }}
  .specs-grid {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(220px,1fr)); gap:10px; }}
  .well {{ background:var(--well); border:1px solid var(--line); border-radius:var(--r-sm); padding:10px 12px; }}
  .k {{ font:600 9.5px var(--mono); letter-spacing:.09em; color:var(--ink-2); }}
  .v {{ margin-top:4px; font:600 15px var(--mono); color:var(--ink); font-variant-numeric:tabular-nums; }}
  .v.acc {{ color:var(--acc); }} .v.live {{ color:var(--live); }}
  .sub {{ margin-top:3px; font:400 11px var(--mono); color:var(--ink-3); }}
  .skins-bar {{ display:flex; flex-wrap:wrap; gap:6px; }}
  .skin-btn.active-skin {{ border-color:var(--acc); color:var(--acc); background:var(--acc-soft); }}
  .launch-grid {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(280px,1fr)); gap:12px; }}
  .launch-card {{ background:var(--well); border:1px solid var(--line); border-radius:var(--r); padding:16px; display:flex; flex-direction:column; gap:8px; cursor:pointer; text-decoration:none; color:inherit; transition:border-color .15s,transform .12s; }}
  .launch-card:hover {{ border-color:var(--acc); transform:translateY(-1px); }}
  .launch-card h3 {{ margin:0; font:600 15px var(--sans); color:var(--ink); display:flex; align-items:center; justify-content:space-between; gap:8px; }}
  .grid {{ display:grid; grid-template-columns:repeat(auto-fill,minmax(310px,1fr)); gap:10px; }}
  .card {{ background:var(--well); border:1px solid var(--line); border-radius:var(--r); padding:13px 14px; display:flex; flex-direction:column; gap:8px; }}
  .card h3 {{ margin:0; font:600 14px var(--sans); }}
  .kind {{ font:600 10px var(--mono); letter-spacing:.08em; color:var(--acc); }}
  .summary {{ color:var(--ink-2); font-size:12.5px; line-height:1.48; flex:1; }}
  .meta {{ font:400 10px var(--mono); color:var(--ink-3); display:flex; justify-content:space-between; gap:8px; }}
  .actions {{ display:flex; flex-wrap:wrap; align-items:center; gap:7px; margin-top:4px; }}
  button,.btn {{ cursor:pointer; border-radius:var(--r-sm); padding:6px 11px; font:600 10.5px var(--mono); letter-spacing:.04em; text-decoration:none; border:1px solid var(--line-2); background:var(--raise); color:var(--ink); white-space:nowrap; display:inline-flex; align-items:center; gap:5px; }}
  button.primary,.btn.primary {{ background:var(--acc); color:var(--acc-ink); border-color:var(--acc); }}
  button.primary:hover,.btn.primary:hover {{ background:var(--acc-hi); border-color:var(--acc-hi); }}
  button.live-btn,.btn.live-btn {{ background:var(--live-soft); border-color:rgba(155,209,107,.5); color:var(--live); }}
  button:hover,.btn:hover {{ border-color:var(--acc); }}
  button.seg {{ padding:5px 9px; font-size:10px; background:var(--well); color:var(--ink-2); }}
  button.seg.active {{ background:var(--acc-soft); border-color:var(--acc); color:var(--acc); }}
  .caps-bar {{ display:flex; flex-wrap:wrap; gap:6px; margin-bottom:10px; }}
  .cap-chip {{ font:500 10px var(--mono); padding:3px 8px; border-radius:var(--r-sm); background:var(--well); border:1px solid var(--line); color:var(--live); }}
  .form-row {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(210px,1fr)); gap:8px; margin-top:8px; }}
  input,select,textarea {{ width:100%; background:var(--ground); color:var(--ink); border:1px solid var(--line-2); border-radius:var(--r-sm); padding:9px 11px; font:400 13px var(--sans); }}
  input:focus,select:focus,textarea:focus {{ outline:none; border-color:var(--acc); }}
  /* Qwen 4 Studio + 1-Click Website Builder Split */
  .qwen-workspace {{ display:grid; grid-template-columns:1.15fr 1fr; gap:14px; align-items:start; }}
  .qwen-shell {{ display:flex; flex-direction:column; gap:10px; }}
  .qwen-toolbar {{ display:flex; flex-wrap:wrap; align-items:center; gap:5px; }}
  .qwen-toolbar button {{ padding:5px 8px; font-size:10px; }}
  .seg-group {{ display:inline-flex; gap:4px; }}
  .config-drawer {{ background:var(--well); border:1px solid rgba(245,165,36,.35); border-radius:var(--r); padding:12px; display:none; flex-direction:column; gap:8px; }}
  .config-drawer.open {{ display:flex; }}
  .qwen-log {{ min-height:210px; max-height:360px; overflow-y:auto; background:var(--ground); border:1px solid var(--line); border-radius:var(--r); padding:12px; display:flex; flex-direction:column; gap:9px; }}
  .msg-bubble {{ max-width:92%; padding:10px 13px; border-radius:var(--r); border:1px solid var(--line); background:var(--well); font:400 13px/1.55 var(--sans); }}
  .msg-body {{ white-space:pre-wrap; }}
  .msg-bubble.user {{ align-self:flex-end; background:rgba(245,165,36,.10); border-color:rgba(245,165,36,.42); }}
  .msg-bubble.ai {{ align-self:flex-start; background:var(--surface); border-color:var(--line-2); }}
  .msg-head {{ font:600 10px var(--mono); letter-spacing:.05em; margin-bottom:4px; display:flex; align-items:center; justify-content:space-between; gap:12px; color:var(--ink-2); }}
  .msg-bubble.ai .msg-head {{ color:var(--acc); }}
  .chip-row {{ display:flex; flex-wrap:wrap; gap:6px; }}
  .prompt-chip {{ font:500 11.5px var(--sans); padding:5px 10px; background:var(--well); border:1px solid var(--line); border-radius:var(--r-sm); color:var(--ink-2); cursor:pointer; }}
  .prompt-chip:hover {{ border-color:var(--acc); color:var(--acc); }}
  /* Built Sites Gallery */
  .site-list {{ display:flex; flex-direction:column; gap:9px; max-height:380px; overflow-y:auto; }}
  .site-item {{ background:var(--well); border:1px solid rgba(155,209,107,.32); border-radius:var(--r); padding:12px; display:flex; flex-direction:column; gap:7px; }}
  .site-item-top {{ display:flex; justify-content:space-between; align-items:center; gap:8px; flex-wrap:wrap; }}
  .site-item h4 {{ margin:0; font:600 14.5px var(--sans); color:var(--ink); }}
  /* ce.comms Hub Bridge */
  .comms-grid {{ display:grid; grid-template-columns:1.1fr 1.4fr; gap:12px; align-items:start; }}
  .comms-log {{ min-height:280px; max-height:420px; overflow-y:auto; background:var(--ground); border:1px solid var(--line); border-radius:var(--r); padding:12px; display:flex; flex-direction:column; gap:8px; font:400 12px/1.5 var(--mono); }}
  .rpc-entry {{ padding:9px 11px; background:var(--well); border:1px solid var(--line); border-radius:var(--r-sm); }}
  .rpc-entry .meta {{ margin-bottom:4px; color:var(--acc); }}
  /* Emberwild Hero + Arena */
  .hero-game {{ position:relative; background:radial-gradient(ellipse at 82% 55%, rgba(245,165,36,.20), rgba(13,15,13,.96) 62%), var(--surface); border:1px solid rgba(245,165,36,.42); border-radius:var(--r); padding:20px 22px; display:grid; grid-template-columns:1.5fr 1fr; gap:18px; align-items:center; }}
  .hero-title {{ font:700 26px var(--sans); margin:6px 0 8px; color:var(--ink); letter-spacing:-.01em; }}
  .badge-live {{ display:inline-flex; align-items:center; gap:5px; padding:3px 8px; border-radius:var(--r-sm); background:var(--live-soft); border:1px solid rgba(155,209,107,.45); color:var(--live); font:600 10px var(--mono); white-space:nowrap; flex-shrink:0; }}
  .badge-amber {{ display:inline-flex; align-items:center; gap:5px; padding:3px 8px; border-radius:var(--r-sm); background:var(--acc-soft); border:1px solid rgba(245,165,36,.45); color:var(--acc); font:600 10px var(--mono); white-space:nowrap; flex-shrink:0; }}
  .arena-wrap {{ display:none; flex-direction:column; gap:8px; background:var(--ground); border:1px solid var(--acc); border-radius:var(--r); padding:12px; }}
  .arena-wrap.open {{ display:flex; }}
  #arenaCanvas {{ width:100%; max-width:920px; height:360px; background:#050605; border:1px solid var(--line-2); border-radius:var(--r-sm); align-self:center; display:block; }}
  #toast {{ position:fixed; bottom:16px; right:16px; background:var(--surface); border:1px solid var(--acc); color:var(--acc); padding:9px 14px; border-radius:var(--r); display:none; font:500 11.5px var(--mono); z-index:99; box-shadow:0 8px 24px rgba(0,0,0,.6); }}
  .install-banner {{ border-color:var(--acc); background:var(--surface); }}
  @media (max-width: 1050px) {{
    .tut-grid, .qwen-workspace, .comms-grid, .hero-game {{ grid-template-columns:1fr; }}
  }}
</style>
</head>
<body>
<aside class="rail">
  <a class="ce-mark" href="/?view=home" data-nav="home" title="ce-os Dark Observatory">ce</a>
  <a class="rail-btn active" data-nav="home" href="/?view=home">OBS</a>
  <a class="rail-btn" data-nav="qwen4" href="/?view=qwen4">QWEN4</a>
  <a class="rail-btn" data-nav="fleet" href="/?view=fleet">FLEET</a>
  <a class="rail-btn" data-nav="comms" href="/?view=comms">COMMS</a>
  <a class="rail-btn" data-nav="games" href="/?view=games">GAMES</a>
  <a class="rail-btn" data-nav="market" href="/?view=market">MKT</a>
  <a class="rail-btn" data-nav="auth" href="/?view=auth">AUTH</a>
  <div class="rail-spacer"></div>
  <a class="rail-btn" data-nav="install" href="/?mode=install">INS</a>
</aside>
<div class="shell">
<header>
  <div class="brand">
    <span class="net">ce-net</span>
    <span class="sep">/</span>
    <span>foreman</span>
    <span class="sep">/</span>
    <span class="acc" id="viewBrandLabel">observatory.</span>
  </div>
  <div class="global-search" id="globalSearchWrap">
    <input id="globalSearchInput" type="search" autocomplete="off" placeholder="Search apps (Photoshop, Word, AutoCAD), laptops, orgs, or ce://site..." />
    <div id="globalSearchDrop" class="gsearch-drop"></div>
  </div>
  <div class="strip">
    <span class="pill live"><span class="dot"></span> node: {node_id}</span>
    <span class="pill acc">mesh: {mesh_status}</span>
    <span class="pill" id="bwrapPill">bwrap: checking</span>
    <span class="pill" id="skinPill">skin: foreman-observatory</span>
  </div>
</header>
<main>
  <!-- Guided Installer Banner -->
  <section id="installPanel" class="panel ticks install-banner" style="display:{install_display};">
    <div class="hdr">
      <span>00 // ce-os GUIDED INSTALLER</span>
      <span style="color:var(--acc);">ce-net · DARK OBSERVATORY</span>
    </div>
    <div style="display:flex;flex-wrap:wrap;align-items:center;justify-content:space-between;gap:12px;">
      <div>
        <div class="v acc">Install ce-os to this laptop</div>
        <div class="sub">Passwordless auto-login + 1-Click Approval Button (no password required). Installs Dark Observatory desktop, Ed25519 sovereign identity, zero-touch mesh auto-join, Qwen 4 + Website Builder, ce.comms, and Emberwild.</div>
      </div>
      <div class="actions">
        <button class="primary" id="btnLaunchInstaller" type="button">Launch Disk Installer</button>
        <button id="btnLiveDesktop" type="button">Continue Live</button>
      </div>
    </div>
  </section>

  <!-- SHARED VISUAL 3-STEP GETTING STARTED GUIDE (Shown at top of Home & Qwen 4!) -->
  <section id="tutorialPanel" class="panel ticks tut-panel">
    <div class="hdr" style="margin-bottom:10px;padding-bottom:8px;">
      <span>GETTING STARTED WITH ce-os · 3 EASY STEPS (ZERO TERMINAL NEEDED)</span>
      <div class="actions" style="margin:0;">
        <span class="badge-live" id="tutQwenQuickPill">Checking Qwen 4...</span>
        <button type="button" id="btnToggleTutorial">Hide Guide</button>
      </div>
    </div>
    <div id="tutorialBody" class="tut-grid">
      <div class="tut-step done-step">
        <div class="step-num"><span class="step-badge">1</span> STEP 1 · WI-FI, PROFILE &amp; ce-net MESH</div>
        <h3>Check Connection &amp; Profile</h3>
        <p id="tutNetSummary">Checking Wi-Fi and nearby ce-net laptops...</p>
        <div class="sub" id="tutProfileSummary" style="color:var(--ink-2);">Loading laptop owner profile...</div>
        <div class="actions">
          <button type="button" class="live-btn" id="btnTutCheckNet">Check Connection</button>
          <button type="button" id="btnEditProfile">Your Profile (Org / M-Pesa)</button>
        </div>
      </div>
      <div class="tut-step">
        <div class="step-num"><span class="step-badge">2</span> STEP 2 · TALK TO QWEN 4 AI</div>
        <h3>Ask Qwen 4 Anything</h3>
        <p>Get help with homework, business ideas, Swahili/English writing, or coding in 1 click.</p>
        <div class="actions">
          <button type="button" data-tut-ask="Give me 3 simple steps to grow a small shop in Nairobi using a website and M-Pesa.">Try Business Tip</button>
          <button type="button" data-tut-ask="Help me understand how solar panels and batteries work in simple words.">Try Homework Help</button>
        </div>
      </div>
      <div class="tut-step accent-step">
        <div class="step-num"><span class="step-badge">3</span> STEP 3 · 1-CLICK WEBSITE HOST</div>
        <h3>Build &amp; Host a Website</h3>
        <p>Type one plain sentence (like "Build a website for Nairobi Solar Shop") and host it live as ce://site for all laptops!</p>
        <div class="actions">
          <button type="button" class="primary" id="btnTutGoSite">Build a Website Now</button>
        </div>
      </div>
    </div>
    <div id="profileDrawer" class="config-drawer" style="margin-top:10px;">
      <div class="k" style="color:var(--acc);">STEP 1 PROFILE · PERSON, ORGANIZATION &amp; M-PESA (BROADCASTS TO ce://comms/nodes)</div>
      <div class="form-row">
        <div>
          <div class="sub" style="margin-bottom:4px;">Your Name</div>
          <input id="profName" placeholder="e.g. Amina Wanjiku" />
        </div>
        <div>
          <div class="sub" style="margin-bottom:4px;">Handle (for ce.comms DM)</div>
          <input id="profHandle" placeholder="e.g. amina-solar" />
        </div>
        <div>
          <div class="sub" style="margin-bottom:4px;">Organization / Shop / School</div>
          <input id="profOrg" placeholder="e.g. Nairobi Solar Cooperative" />
        </div>
        <div>
          <div class="sub" style="margin-bottom:4px;">Location</div>
          <input id="profLocation" placeholder="e.g. Nairobi, Kenya" />
        </div>
        <div>
          <div class="sub" style="margin-bottom:4px;">M-Pesa / Phone</div>
          <input id="profMpesa" placeholder="e.g. 0712 345 678" />
        </div>
        <div>
          <div class="sub" style="margin-bottom:4px;">Site Hosting Price (KES/mo, 0 = Free)</div>
          <input id="profPriceKes" type="number" min="0" value="0" />
        </div>
        <div>
          <div class="sub" style="margin-bottom:4px;">Shared Mesh / ce-cap Hosting Token <span id="profTokHint" style="color:var(--live);"></span></div>
          <input id="profMeshToken" type="password" placeholder="Optional mesh token for remote site hosting" />
        </div>
      </div>
      <div class="actions" style="margin-top:6px;">
        <button type="button" class="primary" id="btnSaveProfile">Save &amp; Register on Mesh</button>
        <button type="button" id="btnCloseProfile">Close</button>
      </div>
    </div>
  </section>

  <!-- VIEW 1: OBSERVATORY HOME (OBS) — 7 BIG VISUAL 1-CLICK ACTION CARDS ABOVE THE FOLD -->
  <div id="view-home" class="view-section">
    <section class="panel ticks">
      <div class="hdr">
        <span>01 // EVERYTHING ON ce-os IN 1 CLICK — ZERO JARGON MAIN DASHBOARD</span>
        <span style="color:var(--live);">ce-net · all 50 laptops connected</span>
      </div>
      <div class="dash-grid">
        <!-- 1. Ask Qwen 4 AI & Build a Website -->
        <div class="dash-card hi-amber" data-card-nav="qwen4">
          <div class="kind">1 · AI &amp; WEBSITES · ce://llm/qwen4-api · ce://site/*</div>
          <h3>Ask Qwen 4 AI &amp; Build a Website <span class="badge-live" id="dashQwenPill">1-CLICK</span></h3>
          <div class="summary">Ask homework, business, or Swahili/English questions and generate + host live websites for all 50 laptops in one plain sentence.</div>
          <div class="dash-mini-btns">
            <button type="button" class="primary" data-stop-nav="qwen4">Ask Qwen 4</button>
            <button type="button" data-dash-site="1">Build a Website</button>
          </div>
        </div>

        <!-- 2. 121 Free Apps -->
        <div class="dash-card hi-amber" data-card-nav="market">
          <div class="kind">2 · FREE SOFTWARE · LAN VILLAGE CACHE</div>
          <h3>121 Free Apps <span class="badge-amber" id="homeCatalogCount">121 APPS</span></h3>
          <div class="summary">Free open-source replacements for Office, Photoshop, CAD, Video, Coding &amp; School — 1 village download serves all 50 laptops.</div>
          <div class="dash-mini-btns">
            <button type="button" class="primary" data-dash-mkt="Word">Word / Office</button>
            <button type="button" data-dash-mkt="Photoshop">Photoshop</button>
            <button type="button" data-dash-mkt="AutoCAD">AutoCAD</button>
            <button type="button" data-stop-nav="market">All 121 ↗</button>
          </div>
        </div>

        <!-- 3. All Mesh Laptops, People & Orgs + Host on Peer Laptop -->
        <div class="dash-card hi-live" data-card-nav="fleet">
          <div class="kind">3 · FLEET DIRECTORY · ce://comms/nodes</div>
          <h3>Mesh Laptops, People &amp; Orgs <span class="badge-live" id="homeFleetCount">FLEET</span></h3>
          <div class="summary">See every laptop on ce-net, the person &amp; organization behind it, live specs, and 1-click Chat Owner or Host My Site Here.</div>
          <div class="dash-mini-btns">
            <button type="button" class="live-btn" data-stop-nav="fleet">Open People &amp; Orgs</button>
            <button type="button" data-stop-nav="fleet">Host on Peer Laptop</button>
          </div>
        </div>

        <!-- 4. Chat, AI Coworkers & M-Pesa (ce.comms) -->
        <div class="dash-card" data-card-nav="comms">
          <div class="kind">4 · MESSAGING &amp; PAYMENTS · ce://comms/hub</div>
          <h3>Chat, AI Coworkers &amp; M-Pesa <span class="badge-live">coms.ce-net.com</span></h3>
          <div class="summary">Encrypted team &amp; shop chat, AI coworkers, and M-Pesa payments via real ce.comms (POST /ce/call &amp; web super-app).</div>
          <div class="dash-mini-btns">
            <button type="button" class="live-btn" data-stop-nav="comms">Open ce.comms</button>
            <a class="btn" href="https://coms.ce-net.com" target="_blank" rel="noopener" data-stop-prop="1">coms.ce-net.com ↗</a>
          </div>
        </div>

        <!-- 5. Spare Compute & KES Earnings -->
        <div class="dash-card hi-live" data-card-nav="market" id="dashComputeCard">
          <div class="kind">5 · EARN FROM IDLE LAPTOP · ce://compute/pool</div>
          <h3>Spare Compute &amp; KES Earnings <span class="badge-amber" id="dashKesBadge">EST. KES/MO</span></h3>
          <div class="summary" id="dashComputeSummary">Checking CPU cores, RAM, power status &amp; estimated KES/day earnings on ce://compute/pool...</div>
          <div class="dash-mini-btns">
            <button type="button" class="primary" data-dash-mkt="Compute">Open Compute Pool</button>
            <span class="pill" id="dashPowerPill" style="padding:3px 7px;font-size:9.5px;">Power: checking</span>
          </div>
        </div>

        <!-- 6. Games & Emberwild Studio -->
        <div class="dash-card" data-card-nav="games">
          <div class="kind">6 · PLAY &amp; MOD · ce://games · MESA / VULKAN</div>
          <h3>Games &amp; Emberwild Studio <span class="badge-amber">PLAY + MOD</span></h3>
          <div class="summary">Play Emberwild, Emberwild Kingdoms, Spacegame &amp; Grid-Game with GPU offload, mod in VS Code, or jump into the instant arena.</div>
          <div class="dash-mini-btns">
            <button type="button" class="primary" data-stop-nav="games">Play Emberwild</button>
            <button type="button" data-stop-nav="games">Mod Studio</button>
          </div>
        </div>

        <!-- 7. Owner Approval Button & Optional Password -->
        <div class="dash-card hi-live span-wide" data-card-nav="auth">
          <div class="kind">7 · OWNER SECURITY · /etc/ce-os/auth-policy.json</div>
          <h3>Owner Approval &amp; Optional Password <span class="badge-live" id="homeAuthPolicyBadge">NO PASSWORD</span></h3>
          <div class="summary" id="homeAuthHeadline">1-Click Approval Active — No Password Needed. Passwordless auto-login with optional password configurable anytime.</div>
          <div class="dash-mini-btns">
            <button type="button" class="live-btn" id="btnHomeTestApprove" data-stop-prop="1">Test 1-Click Approval</button>
            <button type="button" data-stop-nav="auth">Security Settings</button>
          </div>
        </div>
      </div>
    </section>

    <section class="panel">
      <div class="hdr">
        <span>02 // LOCAL &amp; MESH TELEMETRY + 7 HOT-SWITCHABLE SKINS</span>
        <span>ce-net · Dark Observatory</span>
      </div>
      <div class="specs-grid" id="specsGrid">
        <div class="well"><div class="k">CPU</div><div class="v acc" id="spCpu">Probing...</div><div class="sub">Live /proc telemetry</div></div>
        <div class="well"><div class="k">GPU / VULKAN FABRIC</div><div class="v live" id="spGpu">Probing ce-gpu-fabric...</div><div class="sub" id="spGpuSub">Ed25519 ce-cap pool</div></div>
        <div class="well"><div class="k">MEMORY</div><div class="v" id="spRam">Probing...</div><div class="sub">RAM used / total</div></div>
        <div class="well"><div class="k">OS SKINS</div><div class="skins-bar" id="skinsBar" style="margin-top:6px;"></div></div>
      </div>
    </section>

    <section class="panel">
      <div class="hdr">
        <span>03 // LIVE EMERGENT ce:// CAPABILITY REGISTRY</span>
        <span>ephemeral zero-port discovery</span>
      </div>
      <div id="homeCapsBar" class="caps-bar"></div>
    </section>
  </div>

  <!-- VIEW 6: DARK OBSERVATORY SETTINGS — OWNER AUTH & 1-CLICK APPROVAL -->
  <div id="view-auth" class="view-section">
    <section class="panel ticks">
      <div class="hdr">
        <span>SETTINGS // OWNER AUTH &amp; APPROVAL (/etc/ce-os/auth-policy.json)</span>
        <span class="badge-live" id="authPolicyBadge">1-Click Approval Button (Default — No Password Required)</span>
      </div>

      <div class="specs-grid" style="margin-bottom:14px;">
        <div class="well">
          <div class="k">ACTIVE OWNER AUTH MODE</div>
          <div class="v live" id="authModeVal">1-Click Approval Button</div>
          <div class="sub">Default — No Password Required</div>
        </div>
        <div class="well">
          <div class="k">PASSWORD REQUIRED</div>
          <div class="v acc" id="authPwReqVal">NO (password_required: false)</div>
          <div class="sub">Zero password prompts on install or daily use</div>
        </div>
        <div class="well">
          <div class="k">LOGIN &amp; POLICY FILE</div>
          <div class="v" id="authAutologinVal">Passwordless Auto-Login</div>
          <div class="sub" id="authPolicyPathVal">/etc/ce-os/auth-policy.json</div>
        </div>
        <div class="well">
          <div class="k">NETWORK / MESH SECURITY</div>
          <div class="v live">Ed25519 cecap1 Tokens</div>
          <div class="sub">Remote access never uses passwords</div>
        </div>
      </div>

      <div class="well" style="border-color:rgba(155,209,107,.40);margin-bottom:12px;">
        <div style="display:flex;flex-wrap:wrap;align-items:center;justify-content:space-between;gap:12px;">
          <div>
            <div class="k" style="color:var(--live);">DEFAULT EXPERIENCE · ZERO PASSWORD FRICTION</div>
            <h3 style="margin:4px 0 4px;font-size:15px;">1-Click Approval Button (Default — No Password Required)</h3>
            <div class="sub" style="color:var(--ink-2);">When an app needs system permission, ce-os shows a clean Approve / Deny button prompt instead of asking for a password.</div>
          </div>
          <div class="actions">
            <button type="button" class="live-btn" id="btnAuthTestApprove">Test 1-Click Approval Prompt</button>
            <button type="button" class="primary" id="btnAuthUseApproval" style="display:none;">Switch Back to 1-Click Approval Button (No Password)</button>
          </div>
        </div>
        <div id="approvalDemoBox" class="config-drawer" style="margin-top:10px;border-color:rgba(155,209,107,.48);">
          <div class="k" style="color:var(--live);">ce-approve · 1-CLICK OWNER APPROVAL PROMPT PREVIEW</div>
          <div style="font-size:13.5px;color:var(--ink);">Allow <strong>ce-os Dark Observatory</strong> to run an administrative action on this laptop? <em>(No password needed)</em></div>
          <div class="actions">
            <button type="button" class="primary" id="btnDemoApproveYes">✓ Approve Action (1 Click)</button>
            <button type="button" id="btnDemoApproveNo">Deny</button>
          </div>
        </div>
      </div>

      <div class="well" style="border-color:var(--line-2);">
        <div style="display:flex;flex-wrap:wrap;align-items:center;justify-content:space-between;gap:10px;">
          <div>
            <div class="k" style="color:var(--ink-2);">EXPLICITLY OPTIONAL · OFF BY DEFAULT</div>
            <h3 style="margin:4px 0 4px;font-size:15px;">Add Optional Password</h3>
            <div class="sub" style="color:var(--ink-2);">You do NOT need a password to install or use ce-os. Only enable this if you personally choose to add a login password later.</div>
          </div>
          <label style="display:inline-flex;align-items:center;gap:8px;cursor:pointer;font:600 11px var(--mono);color:var(--ink);">
            <input id="toggleOptionalPassword" type="checkbox" style="width:16px;height:16px;margin:0;accent-color:var(--acc);" />
            <span>ENABLE OPTIONAL PASSWORD</span>
          </label>
        </div>

        <form id="optionalPasswordForm" class="config-drawer" style="margin-top:10px;">
          <div class="k" style="color:var(--acc);">CONFIGURE OPTIONAL PASSWORD (MIN 6 CHARS · CAN BE DISABLED ANYTIME)</div>
          <div class="form-row">
            <div>
              <div class="sub" style="margin-bottom:4px;">Optional New Password</div>
              <input id="optPw1" type="password" placeholder="Choose optional password (min 6 chars)" minlength="6" />
            </div>
            <div>
              <div class="sub" style="margin-bottom:4px;">Confirm Optional Password</div>
              <input id="optPw2" type="password" placeholder="Confirm optional password" minlength="6" />
            </div>
          </div>
          <div class="actions" style="margin-top:6px;">
            <button type="submit" class="primary">Save Optional Password</button>
            <button type="button" id="btnCancelOptPw">Keep Passwordless 1-Click Approval</button>
          </div>
        </form>
      </div>
    </section>
  </div>

  <!-- VIEW 2: QWEN 4 CHAT + REAL 1-CLICK WEBSITE BUILDER & ce://site HOST -->
  <div id="view-qwen4" class="view-section">
    <div class="qwen-workspace">
      <!-- LEFT: Qwen 4 AI Chat -->
      <section class="panel ticks qwen-shell">
        <div class="hdr">
          <span>AI // QWEN 4 CHAT (ce://llm/qwen4-api &amp; local)</span>
          <div class="qwen-toolbar">
            <div class="seg-group" id="qwenModeGroup">
              <button type="button" class="seg active" data-qmode="auto">Auto</button>
              <button type="button" class="seg" data-qmode="api">API</button>
              <button type="button" class="seg" data-qmode="local">Local</button>
            </div>
            <span class="badge-live" id="qwenBackendBadge">Checking Qwen 4...</span>
            <button type="button" id="btnQwenRetry">Retry</button>
            <button type="button" id="btnQwenConfig">Settings</button>
            <button type="button" id="btnQwenClear">Clear</button>
          </div>
        </div>

        <div id="qwenConfigDrawer" class="config-drawer">
          <div class="k" style="color:var(--acc);">EMERGENT ce://llm/qwen4 DISCOVERY &amp; OVERRIDE SETTINGS (0600 LOCAL)</div>
          <div class="sub" id="qwenDiscoverySummary">Scanning cell.registry for ce://llm/qwen4-api and ce://llm/qwen4-local...</div>
          <div class="form-row">
            <div>
              <div class="sub" style="margin-bottom:4px;">API Gateway (blank = auto ce://llm/qwen4-api)</div>
              <input id="cfgApiBase" placeholder="Auto-discovered via ce://llm/qwen4-api" />
            </div>
            <div>
              <div class="sub" style="margin-bottom:4px;">API Model ID</div>
              <input id="cfgApiModel" placeholder="qwen/qwen4-35b-a3b" />
            </div>
            <div>
              <div class="sub" style="margin-bottom:4px;">Local Server (blank = auto llama-server / ollama)</div>
              <input id="cfgLocalEndpoint" placeholder="Auto-discovered via cell.registry" />
            </div>
            <div>
              <div class="sub" style="margin-bottom:4px;">API / ce-cap Key <span id="cfgKeyHint" style="color:var(--live);"></span></div>
              <input id="cfgApiKey" type="password" placeholder="Optional key (blank keeps existing)" />
            </div>
          </div>
          <div class="actions" style="margin-top:4px;">
            <button type="button" class="primary" id="btnSaveQwenCfg">Save Settings</button>
            <button type="button" id="btnCloseQwenCfg">Close</button>
          </div>
        </div>

        <div id="qwenLog" class="qwen-log">
          <div class="msg-bubble ai"><div class="msg-head"><span>QWEN 4 // ce-net AI</span><span>READY</span></div><div class="msg-body">Karibu! Ask Qwen 4 anything — homework, coding, business ideas, or modding Emberwild. Want a live website? Use the 1-Click Website Builder right beside this chat!</div></div>
        </div>

        <div class="chip-row" id="qwenChips">
          <button type="button" class="prompt-chip" data-prompt="Write a short WhatsApp marketing message for a Nairobi solar and electronics shop.">Shop WhatsApp Promo</button>
          <button type="button" class="prompt-chip" data-prompt="Help me design a custom quest and boss fight mod for Emberwild.">Mod Emberwild</button>
          <button type="button" class="prompt-chip" data-prompt="Explain how to plan a student Python game project in 4 easy steps.">Student Coding Help</button>
        </div>

        <form id="qwenForm" style="display:flex;gap:8px;">
          <input id="qwenInput" placeholder="Ask Qwen 4 anything in English or Swahili..." required autocomplete="off" />
          <button class="primary" type="submit" id="qwenSendBtn">Send</button>
        </form>
      </section>

      <!-- RIGHT: Real 1-Click Website Builder & ce://site/<slug> Host Harness -->
      <section class="panel ticks qwen-shell" id="siteBuilderPanel">
        <div class="hdr">
          <span>BUILD // 1-CLICK WEBSITE BUILDER &amp; ce://site HOST</span>
          <span class="badge-amber" id="sitesCountBadge">~/Sites · 0 LIVE</span>
        </div>

        <form id="siteBuildForm" style="display:flex;flex-direction:column;gap:8px;">
          <div class="sub" style="color:var(--ink-2);">Describe any business, shop, school, or portfolio in one plain sentence:</div>
          <input id="sitePromptInput" placeholder="e.g. Build a website for Nairobi Solar Shop with M-Pesa ordering" required autocomplete="off" />
          <div style="display:flex;gap:8px;">
            <input id="siteContactInput" placeholder="Optional phone / WhatsApp / M-Pesa (e.g. 0712 345 678)" />
            <button class="primary" type="submit" id="btnBuildSite">Build &amp; Host Website</button>
          </div>
        </form>

        <div class="chip-row" id="siteExamples">
          <button type="button" class="prompt-chip" data-site-ex="Build a website for Nairobi Solar Shop selling home solar kits and batteries with M-Pesa payment">Nairobi Solar Shop</button>
          <button type="button" class="prompt-chip" data-site-ex="Build a website for Mama Grace Tailoring & Fashion Studio in Westlands">Tailoring Studio</button>
          <button type="button" class="prompt-chip" data-site-ex="Build a website for Bright Future Coding & Robotics Club for students">Student Coding Club</button>
        </div>

        <div id="siteBuildStatus" class="well" style="display:none;border-color:rgba(245,165,36,.45);color:var(--acc);font:500 12px var(--mono);"></div>

        <div class="k" style="margin-top:4px;color:var(--live);">LIVE HOSTED WEBSITES (ce://site/* · ACCESSIBLE BY ALL 50 LAPTOPS)</div>
        <div id="sitesList" class="site-list">
          <div class="well"><div class="sub">No websites built yet — click an example above or type one sentence and hit "Build &amp; Host Website"!</div></div>
        </div>
      </section>
    </div>
  </div>

  <!-- VIEW 2B: PEER LAPTOPS, PEOPLE & ORGS + HOSTED MESH SITES (FLEET) -->
  <div id="view-fleet" class="view-section">
    <section class="panel ticks">
      <div class="hdr">
        <span>FLEET // PEER LAPTOPS, PEOPLE &amp; ORGANIZATIONS (ce://comms/nodes)</span>
        <div class="actions" style="margin:0;">
          <span class="badge-live" id="fleetBeaconBadge">Beacon: ready</span>
          <button type="button" id="btnFleetEditProfile">Edit My Profile</button>
          <button type="button" class="live-btn" id="btnFleetSync">Sync Fleet &amp; Beacon</button>
        </div>
      </div>
      <div id="fleetDeployBanner" class="well" style="display:none;margin-bottom:10px;border-color:rgba(245,165,36,.48);color:var(--acc);font:500 12px var(--mono);"></div>
      <div id="fleetNodesGrid" class="grid">
        <div class="well"><div class="sub">Discovering laptops, people, and organizations on ce-net...</div></div>
      </div>
    </section>

    <section class="panel">
      <div class="hdr">
        <span>SITES // HOSTED MESH WEBSITES ACROSS ALL LAPTOPS (ce://comms/sites · ce://site/*)</span>
        <span class="badge-amber" id="fleetSitesBadge">0 SITES</span>
      </div>
      <div id="fleetSitesGrid" class="grid">
        <div class="well"><div class="sub">No mesh websites announced yet — build one in Qwen 4 &amp; Website Builder or host yours on any peer laptop above!</div></div>
      </div>
    </section>
  </div>

  <!-- VIEW 3: REAL CE.COMMS HUB CLIENT (ce://comms/hub + POST /ce/call + coms.ce-net.com) -->
  <div id="view-comms" class="view-section">
    <section class="panel ticks">
      <div class="hdr">
        <span>COMMS // ce.comms — ce://comms/hub (POST /ce/call)</span>
        <div class="actions" style="margin:0;">
          <span class="badge-live" id="commsSourceBadge">RESOLVING ce://comms/hub...</span>
          <a class="btn primary" id="btnOpenCommsApp" href="https://coms.ce-net.com" target="_blank" rel="noopener">Open Full ce.comms ↗</a>
          <button type="button" id="btnCommsConfig">Cap Token</button>
          <button type="button" id="btnCommsRefresh">Sync Hub</button>
        </div>
      </div>

      <div id="commsConfigDrawer" class="config-drawer" style="margin-bottom:12px;">
        <div class="k" style="color:var(--acc);">ce.comms CAPABILITY AUTH (0600 LOCAL STORAGE)</div>
        <div class="form-row">
          <div>
            <div class="sub" style="margin-bottom:4px;">ce://comms/hub Override (blank = emergent cell.registry / coms.ce-net.com)</div>
            <input id="cfgCommsHub" placeholder="Auto-discovered via ce://comms/hub" />
          </div>
          <div>
            <div class="sub" style="margin-bottom:4px;">ce.comms Bearer / ce-cap Token <span id="cfgCommsTokHint" style="color:var(--live);"></span></div>
            <input id="cfgCommsToken" type="password" placeholder="Paste ce.comms token to call POST /ce/call directly" />
          </div>
        </div>
        <div class="actions" style="margin-top:4px;">
          <button type="button" class="primary" id="btnSaveCommsCfg">Save ce.comms Auth</button>
          <button type="button" id="btnCloseCommsCfg">Close</button>
        </div>
      </div>

      <div class="specs-grid" style="margin-bottom:12px;">
        <div class="well">
          <div class="k">DISCOVERED HUB</div>
          <div class="v acc" id="commsHubUrl">https://coms.ce-net.com</div>
          <div class="sub" id="commsRpcUrl">RPC: POST https://coms.ce-net.com/ce/call</div>
        </div>
        <div class="well">
          <div class="k">AUTH POSTURE</div>
          <div class="v live" id="commsAuthState">Ready via coms.ce-net.com</div>
          <div class="sub">Zero duplicate local chat DB — single canonical ce.comms state</div>
        </div>
        <div class="well">
          <div class="k">CANONICAL CAPABILITIES</div>
          <div class="sub" style="color:var(--ink-2);margin-top:6px;">ce://comms/send · ce://comms/dm · ce://comms/contacts · ce://comms/work</div>
        </div>
      </div>

      <div class="comms-grid">
        <div class="well" style="display:flex;flex-direction:column;gap:8px;">
          <div style="display:flex;justify-content:space-between;align-items:center;">
            <span class="k" style="color:var(--acc);">LIVE CONTACTS &amp; WORK (POST /ce/call)</span>
            <div class="actions" style="margin:0;">
              <button type="button" class="seg" id="btnCallContacts">ce://comms/contacts</button>
              <button type="button" class="seg" id="btnCallWork">ce://comms/work</button>
            </div>
          </div>
          <div id="commsRpcData" class="comms-log">
            <div class="rpc-entry">
              <div class="meta"><span>ce://comms/hub</span><span>READY</span></div>
              <div>Click "Open Full ce.comms ↗" to use the full 4-tab ce.comms web super-app, or save your ce.comms capability token above to invoke ce://comms/contacts, ce://comms/work, and ce://comms/send directly via POST /ce/call.</div>
            </div>
          </div>
        </div>

        <div class="well" style="display:flex;flex-direction:column;gap:8px;">
          <div class="k" style="color:var(--acc);">DIRECT ce://comms/send (POST /ce/call)</div>
          <div id="commsSendLog" class="comms-log">
            <div class="rpc-entry">
              <div class="meta"><span>POST /ce/call</span><span>ce://comms/send</span></div>
              <div>Messages sent here dispatch straight to the real ce.comms hub (zero local shadow store).</div>
            </div>
          </div>
          <form id="commsSendForm" style="display:flex;gap:8px;">
            <input id="commsChan" value="#general" style="max-width:130px;" placeholder="#general" required />
            <input id="commsText" placeholder="Send via ce://comms/send to real ce.comms..." required autocomplete="off" />
            <button class="primary" type="submit">Send RPC</button>
          </form>
        </div>
      </div>
    </section>
  </div>

  <!-- VIEW 4: EMBERWILD & CE-NET GAMES LAUNCHER -->
  <div id="view-games" class="view-section">
    <section class="hero-game">
      <div>
        <div style="display:flex;flex-wrap:wrap;gap:6px;align-items:center;">
          <span class="badge-amber">FLAGSHIP · RUST / VULKAN</span>
          <span class="badge-live" id="gamesGpuBadge">MESA / VULKAN GPU ACCEL</span>
          <span class="pill" id="emberwildStatusPill">ce://emberwild</span>
        </div>
        <h2 class="hero-title">Emberwild</h2>
        <div class="summary" style="max-width:640px;">
          Open-source fantasy action &amp; world-building RPG crafted for ce-net. Play locally with hardware Mesa/Vulkan offload, host village co-op worlds, mod quests &amp; shaders directly in VS Code, or jump straight into the built-in offline Starlight Arena.
        </div>
        <div class="actions" style="margin-top:14px;">
          <button class="primary" type="button" data-game-play="emberwild">Play Emberwild (GPU)</button>
          <button type="button" id="btnOpenArena">Instant Offline Arena</button>
          <button type="button" data-game-mod="emberwild">Mod in VS Code</button>
          <a class="btn" href="https://github.com/Leif-Rydenfalk/emberwild-internal" target="_blank" rel="noopener">Source ↗</a>
        </div>
      </div>
      <div class="well" style="display:flex;flex-direction:column;gap:8px;">
        <div class="k" style="color:var(--acc);">HARDWARE GRAPHICS PIPELINE</div>
        <div class="v live" id="gamesGpuReadout">Detecting Vulkan / DRI...</div>
        <div class="sub">Zero software-only lockouts · Automatic PRIME offload via ce-gpu-run</div>
        <div class="sub" style="color:var(--ink-2);">Mod workspace: ~/Games/emberwild</div>
      </div>
    </section>

    <section id="arenaWrap" class="arena-wrap">
      <div class="hdr" style="margin-bottom:4px;padding-bottom:6px;">
        <span>emberwild // starlight arena (built-in offline canvas mode)</span>
        <div class="actions" style="margin:0;">
          <span class="pill acc" id="arenaScore">SCORE: 0 · WAVE: 1</span>
          <span class="pill">WASD / ARROWS MOVE · SPACE PULSE</span>
          <button type="button" id="btnCloseArena">Close Arena</button>
        </div>
      </div>
      <canvas id="arenaCanvas" width="920" height="360"></canvas>
    </section>

    <section class="panel">
      <div class="hdr">
        <span>ce-net OPEN-SOURCE GAME LIBRARY (ce://games)</span>
        <span>1-click GPU play &amp; VS Code modding</span>
      </div>
      <div class="grid" id="gamesGrid">
        <article class="card">
          <div class="kind">STRATEGY · MULTIPLAYER · ce://emberwild-kingdoms</div>
          <h3>Emberwild Kingdoms</h3>
          <div class="summary">Co-op kingdom builder &amp; faction strategy game designed to run across village LAN and ce-net mesh peers.</div>
          <div class="actions">
            <button class="primary" type="button" data-game-play="emberwild-kingdoms">Play (GPU)</button>
            <button type="button" data-game-mod="emberwild-kingdoms">Mod</button>
            <a class="btn" href="https://github.com/Leif-Rydenfalk/emberwild-kingdoms" target="_blank" rel="noopener">Source ↗</a>
          </div>
        </article>
        <article class="card">
          <div class="kind">ARCADE · OPEN SOURCE · ce://spacegame</div>
          <h3>Spacegame</h3>
          <div class="summary">Fast orbital physics &amp; starship sandbox — easy for students to fork, tweak ship physics, and share mods on ce://market.</div>
          <div class="actions">
            <button class="primary" type="button" data-game-play="spacegame">Play (GPU)</button>
            <button type="button" data-game-mod="spacegame">Mod</button>
            <a class="btn" href="https://github.com/Leif-Rydenfalk/spacegame" target="_blank" rel="noopener">Source ↗</a>
          </div>
        </article>
        <article class="card">
          <div class="kind">PUZZLE &amp; SANDBOX · OPEN SOURCE · ce://grid-game</div>
          <h3>Grid-Game</h3>
          <div class="summary">Lightweight tactical grid &amp; logic arena that runs smoothly on every laptop and shares live matches over ce-net.</div>
          <div class="actions">
            <button class="primary" type="button" data-game-play="grid-game">Play (GPU)</button>
            <button type="button" data-game-mod="grid-game">Mod</button>
            <a class="btn" href="https://github.com/Leif-Rydenfalk/grid-game" target="_blank" rel="noopener">Source ↗</a>
          </div>
        </article>
      </div>
    </section>
  </div>

  <!-- VIEW 5: CE://MARKET CATALOG (121+ OPEN-SOURCE REPLACEMENTS) -->
  <div id="view-market" class="view-section">
    <section class="panel ticks">
      <div class="hdr">
        <span id="marketHdrCount">ce://market — 120+ FREE OPEN-SOURCE REPLACEMENTS FOR EXPENSIVE SOFTWARE</span>
        <span class="badge-live">LAN PEER CACHE · 1 VILLAGE DOWNLOAD = ALL 50 LAPTOPS</span>
      </div>
      <div style="display:flex;flex-wrap:wrap;gap:8px;align-items:center;margin-bottom:10px;">
        <input id="search" placeholder="Type any commercial app (Photoshop, Word, Excel, AutoCAD, Premiere, QuickBooks, MATLAB, Unity) or open-source name..." style="flex:1;min-width:280px;" />
        <label style="display:inline-flex;align-items:center;gap:6px;cursor:pointer;font:600 10.5px var(--mono);color:var(--live);padding:7px 10px;border:1px solid rgba(155,209,107,.35);border-radius:var(--r-sm);background:var(--well);white-space:nowrap;">
          <input id="chkOfflineOnly" type="checkbox" style="width:14px;height:14px;margin:0;accent-color:var(--live);" />
          <span>OFFLINE-FRIENDLY ONLY</span>
        </label>
      </div>
      <div class="chip-row" style="margin-bottom:10px;" id="commercialQuickChips">
        <span class="sub" style="align-self:center;margin-right:2px;">Try commercial names:</span>
        <button type="button" class="prompt-chip" data-mkt-q="Photoshop">Photoshop</button>
        <button type="button" class="prompt-chip" data-mkt-q="Word">Word</button>
        <button type="button" class="prompt-chip" data-mkt-q="Excel">Excel</button>
        <button type="button" class="prompt-chip" data-mkt-q="AutoCAD">AutoCAD</button>
        <button type="button" class="prompt-chip" data-mkt-q="SolidWorks">SolidWorks</button>
        <button type="button" class="prompt-chip" data-mkt-q="Premiere">Premiere</button>
        <button type="button" class="prompt-chip" data-mkt-q="Altium">Altium</button>
        <button type="button" class="prompt-chip" data-mkt-q="QuickBooks">QuickBooks</button>
        <button type="button" class="prompt-chip" data-mkt-q="MATLAB">MATLAB</button>
        <button type="button" class="prompt-chip" data-mkt-q="Unity">Unity</button>
        <button type="button" class="prompt-chip" data-mkt-q="">Show All</button>
      </div>
      <div class="skins-bar" id="marketCatBar" style="margin-bottom:10px;"></div>
      <div id="capsBar" class="caps-bar"></div>
      <div id="grid" class="grid"></div>
    </section>

    <section class="panel">
      <div class="hdr"><span>SHARE CAPABILITY, .CELL APP, OR PROGRESS UPDATE</span><span>canonical ce://</span></div>
      <form id="shareForm">
        <div class="form-row">
          <input id="fName" required placeholder="Title (e.g. Solar Irrigation Forecast Cell)" />
          <select id="fKind">
            <option value="capability">Capability</option>
            <option value="cell-app">.cell App</option>
            <option value="progress">Work &amp; Progress Update</option>
          </select>
          <input id="fGithub" placeholder="GitHub Repo URL (https://github.com/...)" />
        </div>
        <div style="margin-top:8px;">
          <textarea id="fSummary" rows="2" required placeholder="What does it do, and how can others use or build upon it?"></textarea>
        </div>
        <div style="margin-top:8px;">
          <button class="primary" type="submit">Publish to ce://market</button>
        </div>
      </form>
    </section>
  </div>
</main>
</div>
<div id="toast"></div>
<script>
const grid = document.getElementById('grid');
const capsBar = document.getElementById('capsBar');
const homeCapsBar = document.getElementById('homeCapsBar');
const skinsBar = document.getElementById('skinsBar');
const search = document.getElementById('search');
const toast = document.getElementById('toast');
const installPanel = document.getElementById('installPanel');
const tutorialPanel = document.getElementById('tutorialPanel');
let allItems = [];
let activeSkin = 'foreman-observatory';
let qwenMode = 'auto';
let qwenHistory = [];

const CeHub = {{
  async get(p) {{ const r = await fetch(p, {{ cache: 'no-store' }}); return [r.status, await r.json().catch(() => ({{}}))]; }},
  async post(p, b) {{
    const r = await fetch(p, {{ method: 'POST', headers: {{ 'Content-Type': 'application/json' }}, body: JSON.stringify(b || {{}}) }});
    return [r.status, await r.json().catch(() => ({{}}))];
  }}
}};

function notify(msg) {{
  toast.textContent = msg;
  toast.style.display = 'block';
  clearTimeout(window.__toastTimer);
  window.__toastTimer = setTimeout(() => toast.style.display = 'none', 3800);
}}

function esc(s) {{
  return String(s || '').replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;').replace(/"/g,'&quot;');
}}

const VIEW_LABELS = {{
  home: 'observatory.',
  qwen4: 'qwen 4 + site builder.',
  fleet: 'fleet · people & orgs.',
  comms: 'ce.comms.',
  games: 'emberwild.',
  market: 'ce://market.',
  auth: 'owner auth & approval.'
}};
let lastFleetNodes = [];
let lastLocalSites = [];

function switchView(view, updateUrl) {{
  if (view === 'install') {{
    installPanel.style.display = 'block';
    view = 'home';
  }}
  if (!VIEW_LABELS[view]) view = 'home';
  document.querySelectorAll('.view-section').forEach(s => s.classList.remove('active'));
  const target = document.getElementById('view-' + view);
  if (target) target.classList.add('active');
  document.querySelectorAll('.rail-btn[data-nav]').forEach(el => {{
    el.classList.toggle('active', el.getAttribute('data-nav') === view);
  }});
  document.getElementById('viewBrandLabel').textContent = VIEW_LABELS[view] || 'observatory.';
  // Show the friendly 3-step tutorial right at top of Home & Qwen 4!
  tutorialPanel.style.display = (view === 'home' || view === 'qwen4') ? 'block' : 'none';
  if (updateUrl) {{
    history.replaceState(null, '', '/?view=' + encodeURIComponent(view));
  }}
  if (view === 'home' || view === 'qwen4') {{ loadNetworkStatus(); loadQwenStatus(); loadProfile(); }}
  if (view === 'home' || view === 'auth') {{ loadAuthPolicy(); }}
  if (view === 'home') {{ loadComputeEarnings(); }}
  if (view === 'home' || view === 'fleet' || view === 'qwen4') {{ loadFleet(); }}
  if (view === 'qwen4') loadSitesList();
  if (view === 'comms') loadCommsStatus();
  if (view === 'games') loadGamesStatus();
}}

document.querySelectorAll('[data-nav]').forEach(el => {{
  el.addEventListener('click', (e) => {{
    e.preventDefault();
    const v = el.getAttribute('data-nav');
    switchView(v, v !== 'install');
  }});
}});

/* ── 3-Step Visual Tutorial Actions ──────────────────────────────────────── */
const tutBody = document.getElementById('tutorialBody');
document.getElementById('btnToggleTutorial').addEventListener('click', (e) => {{
  const hidden = tutBody.style.display === 'none';
  tutBody.style.display = hidden ? 'grid' : 'none';
  e.target.textContent = hidden ? 'Hide Guide' : 'Show 3-Step Guide';
}});

async function loadNetworkStatus() {{
  try {{
    const [, net] = await CeHub.get('/api/network/status');
    document.getElementById('tutNetSummary').textContent = net.label || 'Connected to ce-net';
  }} catch (e) {{}}
}}

const profileDrawer = document.getElementById('profileDrawer');
async function loadProfile() {{
  try {{
    const [, p] = await CeHub.get('/api/profile');
    document.getElementById('profName').value = p.owner_name || '';
    document.getElementById('profHandle').value = p.owner_handle || '';
    document.getElementById('profOrg').value = p.org || '';
    document.getElementById('profLocation').value = p.location || '';
    document.getElementById('profMpesa').value = p.mpesa || '';
    document.getElementById('profPriceKes').value = p.host_price_kes || 0;
    document.getElementById('profTokHint').textContent = p.mesh_token_configured ? '(configured)' : '(not set)';
    const mpesaPart = p.mpesa ? (' · M-Pesa ' + p.mpesa) : '';
    document.getElementById('tutProfileSummary').textContent =
      (p.owner_name || 'Builder') + ' (@' + (p.owner_handle || 'builder') + ') · ' + (p.org || 'ce-net Kenya') + mpesaPart;
  }} catch (e) {{}}
}}
document.getElementById('btnEditProfile').addEventListener('click', () => {{
  profileDrawer.classList.toggle('open');
  loadProfile();
}});
document.getElementById('btnCloseProfile').addEventListener('click', () => profileDrawer.classList.remove('open'));
document.getElementById('btnFleetEditProfile').addEventListener('click', () => {{
  switchView('home', true);
  tutorialPanel.style.display = 'block';
  profileDrawer.classList.add('open');
  loadProfile();
}});
document.getElementById('btnSaveProfile').addEventListener('click', async () => {{
  const payload = {{
    owner_name: document.getElementById('profName').value.trim(),
    owner_handle: document.getElementById('profHandle').value.trim(),
    org: document.getElementById('profOrg').value.trim(),
    location: document.getElementById('profLocation').value.trim(),
    mpesa: document.getElementById('profMpesa').value.trim(),
    host_price_kes: Number(document.getElementById('profPriceKes').value || 0),
    mesh_token: document.getElementById('profMeshToken').value.trim()
  }};
  const [st, d] = await CeHub.post('/api/profile', payload);
  if (st < 300 && d.ok) {{
    document.getElementById('profMeshToken').value = '';
    profileDrawer.classList.remove('open');
    notify('Profile saved & broadcasting to ce://comms/nodes!');
    await Promise.all([loadProfile(), loadFleet()]);
  }} else {{
    notify('Could not save profile: ' + (d.error || st));
  }}
}});

/* ── Peer Laptops, People & Orgs + Cross-Laptop Site Hosting ─────────────── */
function openCommsDm(handle, name) {{
  switchView('comms', true);
  const chan = document.getElementById('commsChan');
  const txt = document.getElementById('commsText');
  chan.value = '@' + String(handle || 'builder').replace(/^@/, '');
  txt.value = 'Habari ' + (name || handle || '') + '! Reaching out from ce-os on ce-net.';
  txt.focus();
  notify('Ready to chat with @' + String(handle || '').replace(/^@/, '') + ' via ce.comms!');
}}

async function deploySiteToPeer(slug, targetEndpoint, targetNodeId, ownerName) {{
  const banner = document.getElementById('fleetDeployBanner');
  if (banner) {{
    banner.style.display = 'block';
    banner.textContent = 'Pushing ce://site/' + slug + ' to ' + (ownerName || targetNodeId) + ' (' + targetEndpoint + ') and verifying SHA-256...';
  }}
  notify('Deploying ce://site/' + slug + ' to peer laptop...');
  const [code, d] = await CeHub.post('/api/site/deploy-remote', {{
    slug,
    target_endpoint: targetEndpoint,
    target_node_id: targetNodeId
  }});
  if (code < 300 && d.ok) {{
    const shortSha = String(d.sha256 || '').slice(0, 12);
    const msg = 'LIVE ON PEER! ce://site/' + slug + ' verified (sha256:' + shortSha + ') -> ' + d.remote_url;
    if (banner) banner.innerHTML = esc(msg) + ' <a class="btn primary" style="margin-left:8px;" href="' + esc(d.remote_url) + '" target="_blank" rel="noopener">OPEN PEER SITE ↗</a>';
    notify('Site hosted on peer laptop! SHA-256 verified.');
    await loadFleet();
  }} else {{
    const err = (d && d.error) ? d.error : ('HTTP ' + code);
    if (banner) banner.textContent = 'Peer hosting error: ' + err;
    notify('Peer host failed: ' + err);
  }}
}}

async function loadFleet() {{
  try {{
    const [, fl] = await CeHub.get('/api/mesh/fleet');
    const nodes = Array.isArray(fl.nodes) ? fl.nodes : [];
    const sites = Array.isArray(fl.sites) ? fl.sites : [];
    lastFleetNodes = nodes;
    const hfc = document.getElementById('homeFleetCount');
    if (hfc) hfc.textContent = nodes.length + ' LAPTOP' + (nodes.length === 1 ? '' : 'S');
    const fsb = document.getElementById('fleetSitesBadge');
    if (fsb) fsb.textContent = sites.length + ' SITE' + (sites.length === 1 ? '' : 'S');
    const bdg = document.getElementById('fleetBeaconBadge');
    if (bdg) {{
      const b = fl.beacon || {{}};
      bdg.textContent = b.last_ok ? 'Beacon: ce://comms/nodes LIVE' : ('Beacon: ' + (b.last_status || 'local ready'));
      bdg.className = b.last_ok ? 'badge-live' : 'badge-amber';
    }}
    const ng = document.getElementById('fleetNodesGrid');
    if (ng) {{
      if (nodes.length === 0) {{
        ng.innerHTML = '<div class="well"><div class="sub">No laptops discovered yet — click Sync Fleet &amp; Beacon.</div></div>';
      }} else {{
        ng.innerHTML = nodes.map(n => {{
          const caps = Array.isArray(n.capabilities) ? n.capabilities : [];
          const price = Number(n.host_price_kes || 0);
          const priceLabel = price > 0 ? (price + ' KES/mo') : 'FREE MESH HOST';
          const online = n.online !== false;
          const isSelf = !!n.is_self;
          return `
            <div class="card" style="border-color:${{isSelf ? 'rgba(245,165,36,.45)' : 'rgba(155,209,107,.35)'}};">
              <div class="site-item-top">
                <div class="kind">${{esc(n.org || 'ce-net Kenya')}} · ${{esc(n.location || 'Kenya')}}</div>
                <span class="${{online ? 'badge-live' : 'badge-amber'}}">${{isSelf ? 'THIS LAPTOP · ONLINE' : (online ? 'ONLINE' : 'STANDBY')}}</span>
              </div>
              <h3>${{esc(n.owner_name || n.hostname || n.node_id)}} <span class="sub" style="font-weight:500;">@${{esc(n.owner_handle || 'builder')}}</span></h3>
              <div class="summary">
                ${{esc(n.hostname || 'ce-os')}} · ${{esc(n.cpu_cores || '?')}} cores · ${{esc(n.ram_gb || '?')}} GiB RAM · ${{esc(n.gpu || 'Mesa / Vulkan')}}<br/>
                <span style="color:var(--acc);">${{esc(priceLabel)}}</span>${{n.mpesa ? (' · M-Pesa: ' + esc(n.mpesa)) : ''}}
              </div>
              <div class="caps-bar" style="margin-bottom:2px;">
                ${{caps.map(c => `<span class="cap-chip">${{esc(c)}}</span>`).join('')}}
              </div>
              <div class="meta"><span>${{esc(n.node_id || '')}}</span><span>${{esc(n.host_endpoint || '')}}</span></div>
              <div class="actions">
                <button type="button" class="live-btn" data-chat-owner="${{esc(n.owner_handle || '')}}" data-chat-name="${{esc(n.owner_name || '')}}">Chat Owner</button>
                ${{(!isSelf && n.host_endpoint) ? `<button type="button" class="primary" data-host-peer-ep="${{esc(n.host_endpoint)}}" data-host-peer-id="${{esc(n.node_id || '')}}" data-host-peer-name="${{esc(n.owner_name || n.hostname || 'Peer')}}">Host My Site Here</button>` : `<button type="button" data-nav-build="1">Build Site Locally</button>`}}
              </div>
            </div>
          `;
        }}).join('');
        ng.querySelectorAll('[data-chat-owner]').forEach(btn => {{
          btn.addEventListener('click', () => openCommsDm(btn.getAttribute('data-chat-owner'), btn.getAttribute('data-chat-name')));
        }});
        ng.querySelectorAll('[data-nav-build]').forEach(btn => {{
          btn.addEventListener('click', () => switchView('qwen4', true));
        }});
        ng.querySelectorAll('[data-host-peer-ep]').forEach(btn => {{
          btn.addEventListener('click', async () => {{
            if (lastLocalSites.length === 0) {{
              await loadSitesList();
            }}
            if (lastLocalSites.length === 0) {{
              switchView('qwen4', true);
              notify('Build a website first in Step 3, then click Host My Site Here!');
              return;
            }}
            const slug = lastLocalSites[0].slug;
            await deploySiteToPeer(
              slug,
              btn.getAttribute('data-host-peer-ep'),
              btn.getAttribute('data-host-peer-id'),
              btn.getAttribute('data-host-peer-name')
            );
          }});
        }});
      }}
    }}
    const sg = document.getElementById('fleetSitesGrid');
    if (sg) {{
      if (sites.length === 0) {{
        sg.innerHTML = '<div class="well"><div class="sub">No mesh websites hosted yet — build one in Qwen 4 &amp; Website Builder!</div></div>';
      }} else {{
        sg.innerHTML = sites.map(s => `
          <div class="card">
            <div class="site-item-top">
              <div class="kind">${{esc(s.org || 'ce-net')}} · ${{esc(s.owner_name || s.owner_handle || 'Builder')}}</div>
              <span class="badge-live">${{esc(s.ce_uri || ('ce://site/' + (s.slug || '')))}}</span>
            </div>
            <h3>${{esc(s.title || s.slug)}}</h3>
            <div class="meta"><span>host: ${{esc(s.host_node_id || 'local')}}</span><span>sha256: ${{esc(String(s.sha256 || '').slice(0, 12))}}</span></div>
            <div class="actions">
              <a class="btn primary" href="${{esc(s.live_url || s.live_path || '#')}}" target="_blank" rel="noopener">OPEN LIVE SITE ↗</a>
              <button type="button" class="live-btn" data-site-chat-owner="${{esc(s.owner_handle || '')}}" data-site-chat-name="${{esc(s.owner_name || '')}}">Chat Owner</button>
            </div>
          </div>
        `).join('');
        sg.querySelectorAll('[data-site-chat-owner]').forEach(btn => {{
          btn.addEventListener('click', () => openCommsDm(btn.getAttribute('data-site-chat-owner'), btn.getAttribute('data-site-chat-name')));
        }});
      }}
    }}
  }} catch (e) {{}}
}}

document.getElementById('btnFleetSync').addEventListener('click', async () => {{
  notify('Registering laptop beacon & syncing fleet directory...');
  await CeHub.post('/api/mesh/beacon', {{}});
  await loadFleet();
  notify('Fleet people, orgs & sites synced!');
}});

/* ── Pass 8: 7-Card Main Dashboard Actions, Compute Earnings & Global Search ─ */
async function loadComputeEarnings() {{
  try {{
    const [, c] = await CeHub.get('/api/compute/earnings');
    const bdg = document.getElementById('dashKesBadge');
    if (bdg) bdg.textContent = '~KES ' + (c.est_kes_per_day || 0) + '/day';
    const sum = document.getElementById('dashComputeSummary');
    if (sum) {{
      sum.innerHTML = '<strong>' + esc(c.cpu_cores || '?') + ' CPU cores · ' + esc(c.ram_gb || '?') + ' GiB RAM</strong> · Est. <span style="color:var(--acc);">KES ' + esc(c.est_kes_per_day || 0) + '/day</span> (~KES ' + esc(c.est_kes_per_month || 0) + '/mo) via ce://compute/pool.';
    }}
    const pp = document.getElementById('dashPowerPill');
    if (pp) {{
      pp.textContent = c.power_label || 'AC Power Ready';
      pp.className = c.ac_power ? 'pill live' : 'pill acc';
    }}
  }} catch (e) {{}}
}}

document.querySelectorAll('[data-card-nav]').forEach(card => {{
  card.addEventListener('click', (e) => {{
    if (e.target.closest('button, a, input')) return;
    switchView(card.getAttribute('data-card-nav'), true);
  }});
}});
document.querySelectorAll('[data-stop-nav]').forEach(btn => {{
  btn.addEventListener('click', (e) => {{
    e.stopPropagation();
    switchView(btn.getAttribute('data-stop-nav'), true);
  }});
}});
document.querySelectorAll('[data-stop-prop]').forEach(el => {{
  el.addEventListener('click', (e) => e.stopPropagation());
}});
document.querySelectorAll('[data-dash-mkt]').forEach(btn => {{
  btn.addEventListener('click', (e) => {{
    e.stopPropagation();
    const q = btn.getAttribute('data-dash-mkt') || '';
    activeMarketCat = 'All';
    search.value = q;
    switchView('market', true);
    renderMarket();
  }});
}});
document.querySelectorAll('[data-dash-site]').forEach(btn => {{
  btn.addEventListener('click', (e) => {{
    e.stopPropagation();
    switchView('qwen4', true);
    const sInp = document.getElementById('sitePromptInput');
    if (sInp) sInp.focus();
  }});
}});

const gSearchInput = document.getElementById('globalSearchInput');
const gSearchDrop = document.getElementById('globalSearchDrop');
let gSearchTimer = null;

function renderGlobalSearchResults(q, data) {{
  const apps = Array.isArray(data.apps) ? data.apps : [];
  const nodes = Array.isArray(data.nodes) ? data.nodes : [];
  const sites = Array.isArray(data.sites) ? data.sites : [];
  if (!q) {{
    gSearchDrop.classList.remove('open');
    return;
  }}
  let html = '';
  if (apps.length > 0) {{
    html += '<div class="k" style="color:var(--acc);">FREE APPS (' + apps.length + ' MATCHES)</div>';
    html += apps.slice(0, 5).map(a => {{
      const reps = (a.replaces_commercial || []).slice(0, 2).join(', ');
      return `<div class="gsearch-item" data-gs-app="${{esc(a.name)}}"><div><strong>${{esc(a.name)}}</strong><div class="sub">${{reps ? ('Replaces: ' + esc(reps)) : esc(a.category)}}</div></div><span class="badge-amber">APP</span></div>`;
    }}).join('');
  }}
  if (nodes.length > 0) {{
    html += '<div class="k" style="color:var(--live);margin-top:4px;">MESH LAPTOPS, PEOPLE &amp; ORGS (' + nodes.length + ')</div>';
    html += nodes.slice(0, 4).map(n => `
      <div class="gsearch-item" data-gs-fleet="1"><div><strong>${{esc(n.owner_name || n.hostname)}}</strong> <span class="sub">@${{esc(n.owner_handle || '')}}</span><div class="sub">${{esc(n.org || 'ce-net')}} · ${{esc(n.location || '')}}</div></div><span class="badge-live">LAPTOP</span></div>
    `).join('');
  }}
  if (sites.length > 0) {{
    html += '<div class="k" style="color:var(--acc);margin-top:4px;">HOSTED ce://site WEBSITES (' + sites.length + ')</div>';
    html += sites.slice(0, 4).map(s => `
      <a class="gsearch-item" href="${{esc(s.live_url || s.live_path || '#')}}" target="_blank" rel="noopener"><div><strong>${{esc(s.title || s.slug)}}</strong><div class="sub">${{esc(s.ce_uri || '')}} · ${{esc(s.org || '')}}</div></div><span class="badge-live">SITE ↗</span></a>
    `).join('');
  }}
  if (!html) {{
    html = '<div class="sub">No matches for "' + esc(q) + '". Try "Photoshop", "Word", "AutoCAD", "Nairobi", or a teammate name.</div>';
  }}
  gSearchDrop.innerHTML = html;
  gSearchDrop.classList.add('open');
  gSearchDrop.querySelectorAll('[data-gs-app]').forEach(el => {{
    el.addEventListener('click', () => {{
      activeMarketCat = 'All';
      search.value = el.getAttribute('data-gs-app');
      gSearchDrop.classList.remove('open');
      switchView('market', true);
      renderMarket();
    }});
  }});
  gSearchDrop.querySelectorAll('[data-gs-fleet]').forEach(el => {{
    el.addEventListener('click', () => {{
      gSearchDrop.classList.remove('open');
      switchView('fleet', true);
    }});
  }});
}}

if (gSearchInput) {{
  gSearchInput.addEventListener('input', () => {{
    const q = (gSearchInput.value || '').trim();
    clearTimeout(gSearchTimer);
    if (!q) {{ gSearchDrop.classList.remove('open'); return; }}
    gSearchTimer = setTimeout(async () => {{
      try {{
        const [, data] = await CeHub.get('/api/search?q=' + encodeURIComponent(q));
        renderGlobalSearchResults(q, data || {{}});
      }} catch (e) {{}}
    }}, 120);
  }});
  gSearchInput.addEventListener('keydown', (e) => {{
    if (e.key === 'Escape') {{ gSearchDrop.classList.remove('open'); gSearchInput.blur(); }}
  }});
  document.addEventListener('click', (e) => {{
    if (!e.target.closest('#globalSearchWrap')) gSearchDrop.classList.remove('open');
  }});
}}

/* ── Owner Auth & 1-Click Approval Policy (/etc/ce-os/auth-policy.json) ──── */
async function loadAuthPolicy() {{
  try {{
    const [, p] = await CeHub.get('/api/auth-policy');
    const isApproval = p.mode !== 'optional_password' && !p.password_required;
    const label = p.label || '1-Click Approval Button (Default — No Password Required)';
    const hb = document.getElementById('homeAuthPolicyBadge');
    if (hb) {{ hb.textContent = isApproval ? 'NO PASSWORD' : 'OPTIONAL PW'; hb.className = isApproval ? 'badge-live' : 'badge-amber'; }}
    const hh = document.getElementById('homeAuthHeadline');
    if (hh) hh.textContent = isApproval
      ? '1-Click Approval Active — No Password Needed. Passwordless auto-login with optional password configurable anytime.'
      : 'Optional Password Enabled — switch back to passwordless 1-Click Approval anytime in Security Settings.';
    const ab = document.getElementById('authPolicyBadge');
    if (ab) {{ ab.textContent = label; ab.className = isApproval ? 'badge-live' : 'badge-amber'; }}
    const mv = document.getElementById('authModeVal');
    if (mv) mv.textContent = isApproval ? '1-Click Approval Button' : 'Optional Password';
    const pv = document.getElementById('authPwReqVal');
    if (pv) pv.textContent = isApproval ? 'NO (password_required: false)' : 'YES (optional password enabled)';
    const av = document.getElementById('authAutologinVal');
    if (av) av.textContent = p.autologin !== false ? 'Passwordless Auto-Login' : 'Login Prompt (Optional)';
    const pp = document.getElementById('authPolicyPathVal');
    if (pp) pp.textContent = p.canonical_path || '/etc/ce-os/auth-policy.json';
    const tog = document.getElementById('toggleOptionalPassword');
    if (tog) tog.checked = !isApproval;
    const btnBack = document.getElementById('btnAuthUseApproval');
    if (btnBack) btnBack.style.display = isApproval ? 'none' : 'inline-flex';
  }} catch (e) {{}}
}}

const approvalDemoBox = document.getElementById('approvalDemoBox');
const optPwForm = document.getElementById('optionalPasswordForm');
document.getElementById('btnHomeTestApprove').addEventListener('click', () => {{
  switchView('auth', true);
  approvalDemoBox.classList.add('open');
}});
document.getElementById('btnAuthTestApprove').addEventListener('click', () => {{
  approvalDemoBox.classList.toggle('open');
}});
document.getElementById('btnDemoApproveYes').addEventListener('click', async () => {{
  approvalDemoBox.classList.remove('open');
  await CeHub.post('/api/auth-policy/test-approval', {{ decision: 'approve' }});
  notify('Approved in 1 click — zero password required!');
}});
document.getElementById('btnDemoApproveNo').addEventListener('click', () => {{
  approvalDemoBox.classList.remove('open');
  notify('Action denied cleanly.');
}});
document.getElementById('toggleOptionalPassword').addEventListener('change', async (e) => {{
  if (e.target.checked) {{
    optPwForm.classList.add('open');
    document.getElementById('optPw1').focus();
  }} else {{
    optPwForm.classList.remove('open');
    const [st] = await CeHub.post('/api/auth-policy', {{ mode: 'approval_button', password_required: false, autologin: true }});
    if (st < 300) {{
      notify('Switched back to 1-Click Approval Button (No Password Required)');
      loadAuthPolicy();
    }}
  }}
}});
document.getElementById('btnCancelOptPw').addEventListener('click', () => {{
  optPwForm.classList.remove('open');
  document.getElementById('toggleOptionalPassword').checked = false;
}});
document.getElementById('btnAuthUseApproval').addEventListener('click', async () => {{
  const [st] = await CeHub.post('/api/auth-policy', {{ mode: 'approval_button', password_required: false, autologin: true }});
  if (st < 300) {{
    optPwForm.classList.remove('open');
    notify('Restored 1-Click Approval Button (Default — No Password Required)');
    loadAuthPolicy();
  }}
}});
optPwForm.addEventListener('submit', async (e) => {{
  e.preventDefault();
  const pw1 = document.getElementById('optPw1').value;
  const pw2 = document.getElementById('optPw2').value;
  const [st, d] = await CeHub.post('/api/auth-policy', {{
    mode: 'optional_password',
    password_required: true,
    password: pw1,
    confirm_password: pw2
  }});
  if (st < 300 && d.ok) {{
    document.getElementById('optPw1').value = '';
    document.getElementById('optPw2').value = '';
    optPwForm.classList.remove('open');
    notify('Optional password saved (you can switch back to 1-Click Approval anytime)');
    loadAuthPolicy();
  }} else {{
    notify(d.error || 'Could not save optional password');
  }}
}});

document.getElementById('btnTutCheckNet').addEventListener('click', async () => {{
  await Promise.all([loadNetworkStatus(), loadQwenStatus(), loadProfile(), loadFleet(), loadAll()]);
  notify('Connection, profile, fleet & Qwen 4 refreshed!');
}});

document.querySelectorAll('[data-tut-ask]').forEach(btn => {{
  btn.addEventListener('click', () => {{
    switchView('qwen4', true);
    document.getElementById('qwenInput').value = btn.getAttribute('data-tut-ask');
    document.getElementById('qwenForm').requestSubmit();
  }});
}});

document.getElementById('btnTutGoSite').addEventListener('click', () => {{
  switchView('qwen4', true);
  const inp = document.getElementById('sitePromptInput');
  inp.focus();
  inp.scrollIntoView({{ behavior: 'smooth', block: 'center' }});
}});

/* ── Qwen 4 Auto-Detection + Friendly Retry + Chat ───────────────────────── */
async function loadQwenStatus() {{
  try {{
    const [, st] = await CeHub.get('/api/qwen4/status');
    qwenMode = st.mode || 'auto';
    document.querySelectorAll('#qwenModeGroup [data-qmode]').forEach(b => {{
      b.classList.toggle('active', b.getAttribute('data-qmode') === qwenMode);
    }});
    const label = st.friendly_status || 'Qwen 4 Ready';
    const badge = document.getElementById('qwenBackendBadge');
    const quick = document.getElementById('tutQwenQuickPill');
    badge.textContent = label;
    quick.textContent = label;
    badge.className = st.ready ? 'badge-live' : 'badge-amber';
    quick.className = st.ready ? 'badge-live' : 'badge-amber';
    document.getElementById('qwenDiscoverySummary').textContent =
      'API: ' + (st.api_base_url || 'standby') + ' (' + (st.api_source || '') + ')  |  Local: ' + (st.local_endpoint || 'standby') + ' (' + (st.local_source || '') + ')';
    document.getElementById('cfgLocalEndpoint').value = st.local_endpoint || '';
    document.getElementById('cfgApiBase').value = st.api_base_url || '';
    document.getElementById('cfgApiModel').value = st.api_model || '';
    document.getElementById('cfgKeyHint').textContent = st.api_configured ? ('(ready: ' + (st.api_key_masked || 'cell.registry') + ')') : '(optional)';
  }} catch (e) {{}}
}}

document.getElementById('btnQwenRetry').addEventListener('click', async () => {{
  notify('Re-scanning ce://llm/qwen4-api & local AI...');
  await loadQwenStatus();
}});

document.querySelectorAll('#qwenModeGroup [data-qmode]').forEach(btn => {{
  btn.addEventListener('click', async () => {{
    qwenMode = btn.getAttribute('data-qmode');
    document.querySelectorAll('#qwenModeGroup [data-qmode]').forEach(b => b.classList.toggle('active', b === btn));
    await CeHub.post('/api/qwen4/config', {{ mode: qwenMode }});
    notify('Qwen 4 mode -> ' + qwenMode);
  }});
}});

const cfgDrawer = document.getElementById('qwenConfigDrawer');
document.getElementById('btnQwenConfig').addEventListener('click', () => cfgDrawer.classList.toggle('open'));
document.getElementById('btnCloseQwenCfg').addEventListener('click', () => cfgDrawer.classList.remove('open'));
document.getElementById('btnSaveQwenCfg').addEventListener('click', async () => {{
  const payload = {{
    mode: qwenMode,
    local_endpoint: document.getElementById('cfgLocalEndpoint').value.trim(),
    api_base_url: document.getElementById('cfgApiBase').value.trim(),
    api_model: document.getElementById('cfgApiModel').value.trim(),
    api_key: document.getElementById('cfgApiKey').value.trim()
  }};
  const [st] = await CeHub.post('/api/qwen4/config', payload);
  if (st < 300) {{
    document.getElementById('cfgApiKey').value = '';
    cfgDrawer.classList.remove('open');
    notify('Saved Qwen 4 settings');
    loadQwenStatus();
  }} else {{
    notify('Could not save settings');
  }}
}});

document.getElementById('btnQwenClear').addEventListener('click', () => {{
  qwenHistory = [];
  document.getElementById('qwenLog').innerHTML =
    '<div class="msg-bubble ai"><div class="msg-head"><span>QWEN 4 // ce-net AI</span><span>NEW CHAT</span></div><div class="msg-body">Conversation cleared. Ask Qwen 4 anything!</div></div>';
}});

document.querySelectorAll('#qwenChips [data-prompt]').forEach(chip => {{
  chip.addEventListener('click', () => {{
    document.getElementById('qwenInput').value = chip.getAttribute('data-prompt');
    document.getElementById('qwenForm').requestSubmit();
  }});
}});

document.getElementById('qwenForm').addEventListener('submit', async (e) => {{
  e.preventDefault();
  const inp = document.getElementById('qwenInput');
  const btn = document.getElementById('qwenSendBtn');
  const prompt = (inp.value || '').trim();
  if (!prompt) return;
  const log = document.getElementById('qwenLog');
  log.insertAdjacentHTML('beforeend', `<div class="msg-bubble user"><div class="msg-head"><span>YOU</span><span>${{esc(qwenMode)}}</span></div><div class="msg-body">${{esc(prompt)}}</div></div>`);
  qwenHistory.push({{ role: 'user', content: prompt }});
  inp.value = '';
  btn.disabled = true;
  btn.textContent = 'Thinking...';
  log.scrollTop = log.scrollHeight;
  try {{
    const [, d] = await CeHub.post('/api/qwen4/chat', {{ prompt, mode: qwenMode, messages: qwenHistory.slice(-10) }});
    const reply = d.reply || d.error || 'No response';
    qwenHistory.push({{ role: 'assistant', content: reply }});
    log.insertAdjacentHTML('beforeend', `<div class="msg-bubble ai"><div class="msg-head"><span>QWEN 4 (${{esc(d.backend || 'ce-net')}})</span><span>${{d.latency_ms || 0}} ms</span></div><div class="msg-body">${{esc(reply)}}</div></div>`);
    log.scrollTop = log.scrollHeight;
  }} catch (err) {{
    notify('Qwen 4 request failed — click Retry');
  }} finally {{
    btn.disabled = false;
    btn.textContent = 'Send';
  }}
}});

/* ── Real 1-Click Website Builder & ce://site/<slug> Host Harness ────────── */
async function loadSitesList() {{
  try {{
    const [, sites] = await CeHub.post('/api/site/list', {{}});
    const arr = Array.isArray(sites) ? sites : [];
    lastLocalSites = arr;
    document.getElementById('sitesCountBadge').textContent = '~/Sites · ' + arr.length + ' LIVE';
    const box = document.getElementById('sitesList');
    if (arr.length === 0) {{
      box.innerHTML = `<div class="well"><div class="sub">No websites built yet — click an example above or type one sentence and hit "Build &amp; Host Website"!</div></div>`;
      return;
    }}
    const peers = (lastFleetNodes || []).filter(n => !n.is_self && n.host_endpoint);
    box.innerHTML = arr.map(s => `
      <div class="site-item">
        <div class="site-item-top">
          <h4>${{esc(s.title)}}</h4>
          <span class="badge-live">${{esc(s.ce_uri)}}</span>
        </div>
        <div class="sub">${{esc(s.disk_path)}} · ${{esc(s.generator)}} · URI: ${{esc(s.ce_uri)}}</div>
        <div class="actions">
          <a class="btn primary" href="${{esc(s.live_path)}}" target="_blank" rel="noopener">OPEN LIVE SITE ↗</a>
          <button type="button" data-site-code="${{esc(s.slug)}}">EDIT IN VS CODE</button>
          <button type="button" class="live-btn" data-site-share="${{esc(s.title)}}|${{esc(s.ce_uri)}}|${{esc(s.ce_uri)}}">SHARE IN ce.comms</button>
          <button type="button" data-site-host-peer="${{esc(s.slug)}}">${{peers.length > 0 ? ('HOST ON ' + esc(peers[0].owner_name || 'PEER')) : 'HOST ON PEER LAPTOP'}}</button>
        </div>
      </div>
    `).join('');
    box.querySelectorAll('[data-site-host-peer]').forEach(b => {{
      b.addEventListener('click', async () => {{
        const slug = b.getAttribute('data-site-host-peer');
        const peersNow = (lastFleetNodes || []).filter(n => !n.is_self && n.host_endpoint);
        if (peersNow.length > 0) {{
          await deploySiteToPeer(slug, peersNow[0].host_endpoint, peersNow[0].node_id, peersNow[0].owner_name);
        }} else {{
          switchView('fleet', true);
          notify('Pick any peer laptop on ce-net to host ce://site/' + slug + '!');
        }}
      }});
    }});
    box.querySelectorAll('[data-site-code]').forEach(b => {{
      b.addEventListener('click', async () => {{
        const slug = b.getAttribute('data-site-code');
        const [, d] = await CeHub.post('/api/site/open-vscode', {{ slug }});
        notify(d.message || ('Opening ~/Sites/' + slug + ' in VS Code'));
      }});
    }});
    box.querySelectorAll('[data-site-share]').forEach(b => {{
      b.addEventListener('click', () => {{
        const [title, uri, lan] = b.getAttribute('data-site-share').split('|');
        switchView('comms', true);
        const inp = document.getElementById('commsText');
        inp.value = 'New live website on ce-net! ' + title + ' -> ' + uri + ' (' + lan + ')';
        inp.focus();
        notify('Ready to share ' + uri + ' in ce.comms — press Send RPC!');
      }});
    }});
  }} catch (e) {{}}
}}

document.querySelectorAll('#siteExamples [data-site-ex]').forEach(chip => {{
  chip.addEventListener('click', () => {{
    document.getElementById('sitePromptInput').value = chip.getAttribute('data-site-ex');
    document.getElementById('sitePromptInput').focus();
  }});
}});

document.getElementById('siteBuildForm').addEventListener('submit', async (e) => {{
  e.preventDefault();
  const prompt = document.getElementById('sitePromptInput').value.trim();
  const contact = document.getElementById('siteContactInput').value.trim();
  if (!prompt) return;
  const btn = document.getElementById('btnBuildSite');
  const statusEl = document.getElementById('siteBuildStatus');
  btn.disabled = true;
  btn.textContent = 'Building...';
  statusEl.style.display = 'block';
  statusEl.textContent = 'Building website with Qwen 4 & hosting live at ce://site/...';
  try {{
    const [code, d] = await CeHub.post('/api/site/build', {{ prompt, contact }});
    if (code < 300 && d.ok) {{
      statusEl.innerHTML = 'LIVE! <strong>' + esc(d.title) + '</strong> hosted at <strong>' + esc(d.ce_uri) + '</strong> (' + esc(d.disk_path) + ') in ' + (d.latency_ms || 0) + ' ms.';
      document.getElementById('sitePromptInput').value = '';
      notify('Website live at ' + d.ce_uri + '!');
      await Promise.all([loadSitesList(), loadAll()]);
    }} else {{
      statusEl.textContent = 'Could not build site: ' + (d.error || ('HTTP ' + code));
    }}
  }} catch (err) {{
    statusEl.textContent = 'Request failed — please retry.';
  }} finally {{
    btn.disabled = false;
    btn.textContent = 'Build & Host Website';
  }}
}});

/* ── Real ce.comms Hub Bridge (ce://comms/hub + POST /ce/call) ───────────── */
async function loadCommsStatus() {{
  try {{
    const [, st] = await CeHub.get('/api/comms/status');
    document.getElementById('commsSourceBadge').textContent = st.source || 'ce://comms/hub';
    document.getElementById('commsHubUrl').textContent = st.hub_url || 'https://coms.ce-net.com';
    document.getElementById('commsRpcUrl').textContent = 'RPC: POST ' + (st.rpc_url || 'https://coms.ce-net.com/ce/call');
    document.getElementById('btnOpenCommsApp').href = st.hub_url || 'https://coms.ce-net.com';
    document.getElementById('commsAuthState').textContent = st.token_configured
      ? ('Token configured (' + st.token_masked + ')')
      : 'Open coms.ce-net.com or add ce-cap token';
    document.getElementById('cfgCommsHub').value = st.hub_override || '';
    document.getElementById('cfgCommsTokHint').textContent = st.token_configured ? ('(saved: ' + st.token_masked + ')') : '(not set)';
  }} catch (e) {{}}
}}

const commsDrawer = document.getElementById('commsConfigDrawer');
document.getElementById('btnCommsConfig').addEventListener('click', () => commsDrawer.classList.toggle('open'));
document.getElementById('btnCloseCommsCfg').addEventListener('click', () => commsDrawer.classList.remove('open'));
document.getElementById('btnSaveCommsCfg').addEventListener('click', async () => {{
  const [st] = await CeHub.post('/api/comms/config', {{
    hub_override: document.getElementById('cfgCommsHub').value.trim(),
    cap_token: document.getElementById('cfgCommsToken').value.trim()
  }});
  if (st < 300) {{
    document.getElementById('cfgCommsToken').value = '';
    commsDrawer.classList.remove('open');
    notify('Saved ce.comms auth configuration');
    loadCommsStatus();
  }} else {{
    notify('Failed to save ce.comms settings');
  }}
}});

async function invokeCommsRpc(cap, extra, targetElId) {{
  const box = document.getElementById(targetElId);
  const [status, res] = await CeHub.post('/api/comms/call', Object.assign({{ cap }}, extra || {{}}));
  const summary = res.ok
    ? JSON.stringify(res, null, 2)
    : ('HTTP ' + status + ': ' + (res.error || res.text || 'auth required — click Open Full ce.comms ↗ or add Cap Token'));
  box.insertAdjacentHTML('beforeend',
    `<div class="rpc-entry"><div class="meta"><span>${{esc(cap)}}</span><span>HTTP ${{status}}</span></div><div style="white-space:pre-wrap;word-break:break-word;">${{esc(summary)}}</div></div>`
  );
  box.scrollTop = box.scrollHeight;
}}

document.getElementById('btnCallContacts').addEventListener('click', () => invokeCommsRpc('ce://comms/contacts', {{}}, 'commsRpcData'));
document.getElementById('btnCallWork').addEventListener('click', () => invokeCommsRpc('ce://comms/work', {{}}, 'commsRpcData'));
document.getElementById('btnCommsRefresh').addEventListener('click', () => {{ loadCommsStatus(); notify('Refreshed ce://comms/hub discovery'); }});
document.getElementById('commsSendForm').addEventListener('submit', async (e) => {{
  e.preventDefault();
  const channel = document.getElementById('commsChan').value.trim() || '#general';
  const inp = document.getElementById('commsText');
  const text = inp.value.trim();
  if (!text) return;
  inp.value = '';
  await invokeCommsRpc('ce://comms/send', {{ channel, text }}, 'commsSendLog');
}});

/* ── Emberwild & Games + Built-In Offline Arena ──────────────────────────── */
async function loadGamesStatus() {{
  try {{
    const [, st] = await CeHub.get('/api/games/status');
    const rd = document.getElementById('gamesGpuReadout');
    if (st.vulkan_ready && st.dri_render) {{
      rd.textContent = 'VULKAN + DRI HARDWARE ACTIVE';
    }} else if (st.vulkan_ready) {{
      rd.textContent = 'VULKAN ICD READY (MESA)';
    }} else {{
      rd.textContent = 'MESA OPENGL / SOFTWARE READY';
    }}
    const ew = st.games && st.games.emberwild;
    document.getElementById('emberwildStatusPill').textContent = (ew && ew.installed) ? 'NATIVE INSTALLED' : 'ARENA + 1-CLICK INSTALL';
  }} catch (e) {{}}
}}

document.querySelectorAll('[data-game-play]').forEach(btn => {{
  btn.addEventListener('click', async () => {{
    const game = btn.getAttribute('data-game-play');
    notify('Launching ' + game + ' with hardware GPU offload...');
    const [, d] = await CeHub.post('/api/games/launch', {{ game, action: 'play' }});
    notify(d.message || ('Launched ' + game));
    if (game === 'emberwild' && d.launched === false) startArena();
  }});
}});

document.querySelectorAll('[data-game-mod]').forEach(btn => {{
  btn.addEventListener('click', async () => {{
    const game = btn.getAttribute('data-game-mod');
    notify('Opening ' + game + ' mod workspace in VS Code...');
    const [, d] = await CeHub.post('/api/games/launch', {{ game, action: 'mod' }});
    notify(d.message || ('Opened ' + game + ' for modding'));
  }});
}});

let arenaRaf = null;
function startArena() {{
  const wrap = document.getElementById('arenaWrap');
  wrap.classList.add('open');
  const cv = document.getElementById('arenaCanvas');
  const ctx = cv.getContext('2d');
  const keys = {{}};
  window.onkeydown = e => {{ keys[e.code] = true; if (['ArrowUp','ArrowDown','ArrowLeft','ArrowRight','Space'].includes(e.code)) e.preventDefault(); }};
  window.onkeyup = e => {{ keys[e.code] = false; }};
  const player = {{ x: 460, y: 180, r: 10, pulse: 0 }};
  let embers = [], sparks = [], score = 0, wave = 1, tick = 0;
  function spawnEmber() {{
    const side = Math.floor(Math.random() * 4);
    const x = side === 0 ? 0 : side === 1 ? cv.width : Math.random() * cv.width;
    const y = side === 2 ? 0 : side === 3 ? cv.height : Math.random() * cv.height;
    embers.push({{ x, y, s: 1.1 + wave * 0.16, r: 7 }});
  }}
  if (arenaRaf) cancelAnimationFrame(arenaRaf);
  function loop() {{
    tick++;
    if (tick % Math.max(24, 65 - wave * 5) === 0) spawnEmber();
    const sp = 3.8;
    if (keys['KeyW'] || keys['ArrowUp']) player.y = Math.max(14, player.y - sp);
    if (keys['KeyS'] || keys['ArrowDown']) player.y = Math.min(cv.height - 14, player.y + sp);
    if (keys['KeyA'] || keys['ArrowLeft']) player.x = Math.max(14, player.x - sp);
    if (keys['KeyD'] || keys['ArrowRight']) player.x = Math.min(cv.width - 14, player.x + sp);
    if (keys['Space'] && player.pulse <= 0) {{
      player.pulse = 28;
      embers = embers.filter(em => {{
        const d = Math.hypot(em.x - player.x, em.y - player.y);
        if (d < 110) {{ score += 10; sparks.push({{ x: em.x, y: em.y, life: 18 }}); return false; }}
        return true;
      }});
      wave = 1 + Math.floor(score / 80);
    }}
    if (player.pulse > 0) player.pulse--;
    ctx.fillStyle = '#060706'; ctx.fillRect(0, 0, cv.width, cv.height);
    ctx.strokeStyle = 'rgba(245,165,36,0.08)';
    for (let x = 0; x < cv.width; x += 46) {{ ctx.beginPath(); ctx.moveTo(x, 0); ctx.lineTo(x, cv.height); ctx.stroke(); }}
    for (let y = 0; y < cv.height; y += 46) {{ ctx.beginPath(); ctx.moveTo(0, y); ctx.lineTo(cv.width, y); ctx.stroke(); }}
    if (player.pulse > 14) {{
      ctx.strokeStyle = 'rgba(245,165,36,' + ((player.pulse - 14) / 14) + ')';
      ctx.lineWidth = 2; ctx.beginPath(); ctx.arc(player.x, player.y, (28 - player.pulse) * 8, 0, Math.PI * 2); ctx.stroke();
    }}
    embers.forEach(em => {{
      const a = Math.atan2(player.y - em.y, player.x - em.x);
      em.x += Math.cos(a) * em.s; em.y += Math.sin(a) * em.s;
      ctx.fillStyle = '#ef4444'; ctx.beginPath(); ctx.arc(em.x, em.y, em.r, 0, Math.PI * 2); ctx.fill();
      if (Math.hypot(em.x - player.x, em.y - player.y) < player.r + em.r) {{ score = Math.max(0, score - 5); em.x = -20; }}
    }});
    sparks = sparks.filter(s => {{ s.life--; ctx.fillStyle = '#9bd16b'; ctx.fillRect(s.x - 2, s.y - 2, 4, 4); return s.life > 0; }});
    ctx.fillStyle = '#f5a524'; ctx.beginPath(); ctx.arc(player.x, player.y, player.r, 0, Math.PI * 2); ctx.fill();
    document.getElementById('arenaScore').textContent = 'SCORE: ' + score + ' · WAVE: ' + wave;
    arenaRaf = requestAnimationFrame(loop);
  }}
  loop();
}}
document.getElementById('btnOpenArena').addEventListener('click', startArena);
document.getElementById('btnCloseArena').addEventListener('click', () => {{
  if (arenaRaf) cancelAnimationFrame(arenaRaf);
  document.getElementById('arenaWrap').classList.remove('open');
}});

/* ── Market, Specs, & Skins ──────────────────────────────────────────────── */
let activeMarketCat = 'All';
const chkOfflineOnly = document.getElementById('chkOfflineOnly');
const marketCatBar = document.getElementById('marketCatBar');

function renderMarketCategories() {{
  if (!marketCatBar) return;
  const counts = {{ All: allItems.length }};
  for (const it of allItems) {{
    const c = it.category || 'Other';
    counts[c] = (counts[c] || 0) + 1;
  }}
  const order = [
    'All', 'Office & Docs', 'Design & Photo', '3D, CAD & Electronics',
    'Video & Audio', 'Dev & Game Craft', 'Business & Finance',
    'Education & Science', 'Comms & Utilities', 'ce-net Core'
  ];
  const cats = order.filter(c => counts[c]).concat(Object.keys(counts).filter(c => !order.includes(c)));
  marketCatBar.innerHTML = cats.map(c =>
    `<button type="button" class="seg ${{c === activeMarketCat ? 'active' : ''}}" data-mkt-cat="${{esc(c)}}">${{esc(c)}} (${{counts[c]}})</button>`
  ).join('');
  marketCatBar.querySelectorAll('[data-mkt-cat]').forEach(btn => {{
    btn.addEventListener('click', () => {{
      activeMarketCat = btn.getAttribute('data-mkt-cat');
      renderMarket();
    }});
  }});
}}

function renderMarket() {{
  renderMarketCategories();
  const q = (search.value || '').trim().toLowerCase();
  const tokens = q ? q.split(/\s+/).filter(Boolean) : [];
  const offOnly = !!(chkOfflineOnly && chkOfflineOnly.checked);
  const filtered = allItems.filter(i => {{
    if (offOnly && !i.offline_friendly) return false;
    if (activeMarketCat !== 'All' && (i.category || '') !== activeMarketCat) return false;
    if (tokens.length === 0) return true;
    const hay = (
      (i.name || '') + ' ' + (i.id || '') + ' ' + (i.category || '') + ' ' +
      (i.capability || '') + ' ' + (i.summary || '') + ' ' +
      (i.replaces_commercial || []).join(' ') + ' ' + (i.tags || []).join(' ')
    ).toLowerCase();
    return tokens.every(t => hay.includes(t));
  }});
  const cnt = document.getElementById('homeCatalogCount');
  if (cnt) cnt.textContent = allItems.length + ' APPS';
  const hdr = document.getElementById('marketHdrCount');
  if (hdr) hdr.textContent = 'ce://market — ' + filtered.length + ' OF ' + allItems.length + ' FREE OPEN-SOURCE APPS';

  if (filtered.length === 0) {{
    grid.innerHTML = '<div class="well"><div class="sub">No matching apps for "' + esc(search.value) + '". Try "Photoshop", "Word", "Excel", "AutoCAD", "Premiere", or click "Show All".</div></div>';
    return;
  }}
  grid.innerHTML = filtered.map(i => {{
    const reps = Array.isArray(i.replaces_commercial) && i.replaces_commercial.length > 0
      ? i.replaces_commercial.slice(0, 3).join(' · ')
      : '';
    return `
      <article class="card">
        <div class="site-item-top">
          <div class="kind">${{esc(i.category || i.kind)}} · ~${{esc(i.size_mb || 20)}} MB</div>
          ${{i.offline_friendly ? '<span class="badge-live">OFFLINE READY</span>' : '<span class="badge-amber">ONLINE</span>'}}
        </div>
        <h3>${{esc(i.name)}}</h3>
        ${{reps ? `<div style="margin-top:-2px;"><span class="badge-amber" style="white-space:normal;">Replaces: ${{esc(reps)}}</span></div>` : ''}}
        <div class="summary">${{esc(i.summary)}}</div>
        <div class="sub" style="color:var(--live);">${{esc(i.lan_cache_hint || 'LAN peer cache enabled')}}</div>
        <div class="meta"><span>${{esc(i.install_cmd)}}</span><span>${{esc(i.cell_uri)}}</span></div>
        <div class="actions">
          <button class="primary" type="button" data-install="${{esc(i.id)}}">1-Click Install</button>
          <a class="btn" href="${{esc(i.github_url)}}" target="_blank" rel="noopener">Source ↗</a>
        </div>
      </article>
    `;
  }}).join('');
  grid.querySelectorAll('[data-install]').forEach(btn => {{
    btn.addEventListener('click', () => installItem(btn.getAttribute('data-install')));
  }});
}}

if (chkOfflineOnly) chkOfflineOnly.addEventListener('change', renderMarket);
document.querySelectorAll('#commercialQuickChips [data-mkt-q]').forEach(btn => {{
  btn.addEventListener('click', () => {{
    activeMarketCat = 'All';
    search.value = btn.getAttribute('data-mkt-q') || '';
    renderMarket();
  }});
}});

async function setSkin(skinId) {{
  activeSkin = skinId;
  document.documentElement.setAttribute('data-skin', skinId);
  document.getElementById('skinPill').textContent = 'skin: ' + skinId;
  skinsBar.querySelectorAll('[data-skin-btn]').forEach(b => {{
    b.classList.toggle('active-skin', b.getAttribute('data-skin-btn') === skinId);
  }});
  await CeHub.post('/api/skin', {{ skin: skinId }});
  notify('Switched skin -> ' + skinId);
}}

async function loadSpecs() {{
  try {{
    const [, sp] = await CeHub.get('/api/specs');
    document.getElementById('spCpu').textContent = sp.cpu_cores + ' CORES · LOAD ' + Number(sp.load_1m || 0).toFixed(2);
    document.getElementById('spRam').textContent = sp.ram_used_mb + ' / ' + sp.ram_total_mb + ' MiB';
    const devs = (sp.gpu_fabric && sp.gpu_fabric.devices) || [];
    if (devs.length > 0) {{
      const g = devs[0];
      const used = Math.max(0, (g.vram_total_mb || 0) - (g.vram_free_mb || 0));
      document.getElementById('spGpu').textContent = used + ' / ' + (g.vram_total_mb || 0) + ' MiB VRAM';
      document.getElementById('spGpuSub').textContent = (g.vendor || '').toUpperCase() + ' · ' + (g.model || '');
    }} else {{
      document.getElementById('spGpu').textContent = 'MESA / CPU FABRIC READY';
    }}
    const bw = sp.bwrap || {{}};
    document.getElementById('bwrapPill').textContent = bw.available ? 'bwrap: isolated' : 'bwrap: missing';
    if (sp.active_skin) {{
      activeSkin = sp.active_skin;
      document.documentElement.setAttribute('data-skin', activeSkin);
      document.getElementById('skinPill').textContent = 'skin: ' + activeSkin;
    }}
    skinsBar.innerHTML = (sp.skins || []).map(sk =>
      `<button type="button" class="skin-btn ${{sk === activeSkin ? 'active-skin' : ''}}" data-skin-btn="${{esc(sk)}}">${{esc(sk)}}</button>`
    ).join('');
    skinsBar.querySelectorAll('[data-skin-btn]').forEach(btn => {{
      btn.addEventListener('click', () => setSkin(btn.getAttribute('data-skin-btn')));
    }});
  }} catch (e) {{}}
}}

async function loadAll() {{
  const [[, cat], [, reg]] = await Promise.all([CeHub.get('/api/catalog'), CeHub.get('/api/registry')]);
  allItems = Array.isArray(cat) ? cat : [];
  const chips = (Array.isArray(reg) ? reg : []).map(r => `<span class="cap-chip">● ${{esc(r.capability)}} (${{esc(r.cell_uri)}})</span>`).join('');
  capsBar.innerHTML = chips;
  homeCapsBar.innerHTML = chips;
  renderMarket();
  loadSpecs();
}}

async function installItem(id) {{
  const [st, data] = await CeHub.post('/api/install', {{ id }});
  notify(st < 300 ? 'Installed ' + (data.name || id) + '!' : 'Error: ' + (data.error || st));
}}

document.getElementById('btnLiveDesktop').addEventListener('click', () => {{
  installPanel.style.display = 'none';
}});
document.getElementById('btnLaunchInstaller').addEventListener('click', async () => {{
  notify('Launching ce-os installer...');
  await CeHub.post('/api/launch-installer', {{}});
}});

document.getElementById('shareForm').addEventListener('submit', async (e) => {{
  e.preventDefault();
  const payload = {{
    name: document.getElementById('fName').value,
    kind: document.getElementById('fKind').value,
    github_url: document.getElementById('fGithub').value,
    summary: document.getElementById('fSummary').value
  }};
  const [st] = await CeHub.post('/api/share', payload);
  if (st < 300) {{
    e.target.reset();
    notify('Published to local & mesh ce://market!');
    await loadAll();
  }} else {{
    notify('Failed to publish item');
  }}
}});

search.addEventListener('input', renderMarket);

const params = new URLSearchParams(location.search);
let initialView = params.get('view') || 'home';
if (params.get('install')) {{
  initialView = 'market';
  search.value = params.get('install');
}}
if (params.get('mode') === 'install') {{
  installPanel.style.display = 'block';
}}
switchView(initialView, false);
loadAll();
</script>
</body>
</html>"##,
        node_id = store.node_id,
        mesh_status = mesh_status,
        install_display = if install_mode { "block" } else { "none" }
    )
}

fn write_http(mut stream: TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
}

fn url_decode_simple(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_param(raw_target: &str, key: &str) -> Option<String> {
    let qs = raw_target.split_once('?')?.1;
    for pair in qs.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(url_decode_simple(v));
            }
        }
    }
    None
}

fn status_line(code: u16) -> &'static str {
    match code {
        200 => "200 OK",
        201 => "201 Created",
        204 => "204 No Content",
        400 => "400 Bad Request",
        401 => "401 Unauthorized",
        403 => "403 Forbidden",
        404 => "404 Not Found",
        408 => "408 Request Timeout",
        413 => "413 Payload Too Large",
        429 => "429 Too Many Requests",
        431 => "431 Request Header Fields Too Large",
        502 => "502 Bad Gateway",
        503 => "503 Service Unavailable",
        507 => "507 Insufficient Storage",
        _ => "500 Internal Server Error",
    }
}

fn err_status_for_write(e: &str) -> &'static str {
    if is_enospc_error(e) {
        status_line(507)
    } else {
        status_line(400)
    }
}

fn is_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.to_ipv4_mapped().map(|v| v.is_loopback()).unwrap_or(false)
        }
    }
}

fn is_loopback_peer(stream: &TcpStream) -> bool {
    stream
        .peer_addr()
        .map(|addr| is_loopback_ip(addr.ip()))
        .unwrap_or(false)
}

/// Only public read-only site/health/catalog endpoints + token-authenticated remote site receive
/// are reachable from non-loopback LAN peers. ALL owner-control & mutating routes require 127.0.0.1!
fn is_lan_public_route(method: &str, path: &str) -> bool {
    if method == "OPTIONS" {
        return true;
    }
    if (method == "GET" || method == "HEAD") && path.starts_with("/sites/") {
        return true;
    }
    matches!(
        (method, path),
        ("GET", "/api/health")
            | ("GET", "/api/catalog")
            | ("POST", "/api/site/receive")
    )
}

enum BoundedLine {
    Ok(String),
    Eof,
    TooLarge,
    IoErr,
}

fn read_line_bounded<R: BufRead>(reader: &mut R, max_bytes: usize) -> BoundedLine {
    let mut buf = Vec::with_capacity(256);
    loop {
        let avail = match reader.fill_buf() {
            Ok(b) if b.is_empty() => {
                if buf.is_empty() {
                    return BoundedLine::Eof;
                }
                return BoundedLine::Ok(String::from_utf8_lossy(&buf).into_owned());
            }
            Ok(b) => b,
            Err(_) => return BoundedLine::IoErr,
        };
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if buf.len() + take > max_bytes {
                return BoundedLine::TooLarge;
            }
            buf.extend_from_slice(&avail[..take]);
            reader.consume(take);
            return BoundedLine::Ok(String::from_utf8_lossy(&buf).into_owned());
        }
        let avail_len = avail.len();
        if buf.len() + avail_len > max_bytes {
            return BoundedLine::TooLarge;
        }
        buf.extend_from_slice(avail);
        reader.consume(avail_len);
    }
}

struct ConnGuard;
impl ConnGuard {
    fn try_acquire() -> Option<Self> {
        let mut cur = ACTIVE_CONNS.load(Ordering::Acquire);
        loop {
            if cur >= MAX_CONCURRENT_CONNS {
                return None;
            }
            match ACTIVE_CONNS.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(Self),
                Err(actual) => cur = actual,
            }
        }
    }
}
impl Drop for ConnGuard {
    fn drop(&mut self) {
        ACTIVE_CONNS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn handle_client(stream: TcpStream, store: Arc<MarketStore>, port: u16) {
    let loopback = is_loopback_peer(&stream);
    handle_client_with_peer(stream, store, port, loopback);
}

fn handle_client_with_peer(
    stream: TcpStream,
    store: Arc<MarketStore>,
    port: u16,
    is_loopback: bool,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    let request_line = match read_line_bounded(&mut reader, MAX_REQUEST_LINE_BYTES) {
        BoundedLine::Ok(s) => s,
        BoundedLine::TooLarge => {
            write_http(
                stream,
                status_line(431),
                "application/json",
                br#"{"ok":false,"error":"request line exceeds 4 KiB cap"}"#,
            );
            return;
        }
        BoundedLine::Eof | BoundedLine::IoErr => return,
    };
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0];
    let raw_target = parts[1];
    let path = raw_target.split('?').next().unwrap_or("/");

    let mut content_len: usize = 0;
    let mut auth_token: Option<String> = None;
    let mut total_hdr_bytes: usize = request_line.len();
    let mut hdr_count: usize = 0;
    loop {
        let remaining = MAX_HEADER_BYTES_TOTAL.saturating_sub(total_hdr_bytes);
        if remaining == 0 || hdr_count >= MAX_HEADER_COUNT {
            write_http(
                stream,
                status_line(431),
                "application/json",
                br#"{"ok":false,"error":"HTTP headers exceed 16 KiB / 64-header security cap"}"#,
            );
            return;
        }
        let line = match read_line_bounded(&mut reader, remaining) {
            BoundedLine::Ok(s) => s,
            BoundedLine::TooLarge => {
                write_http(
                    stream,
                    status_line(431),
                    "application/json",
                    br#"{"ok":false,"error":"HTTP headers exceed 16 KiB security cap"}"#,
                );
                return;
            }
            BoundedLine::Eof => break,
            BoundedLine::IoErr => return,
        };
        total_hdr_bytes += line.len();
        hdr_count += 1;
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                match v.trim().parse::<usize>() {
                    Ok(n) if n <= MAX_BODY_BYTES => content_len = n,
                    Ok(_) => {
                        write_http(
                            stream,
                            status_line(413),
                            "application/json",
                            br#"{"ok":false,"error":"request body exceeds 1 MiB cap"}"#,
                        );
                        return;
                    }
                    Err(_) => {
                        write_http(
                            stream,
                            status_line(400),
                            "application/json",
                            br#"{"ok":false,"error":"invalid Content-Length"}"#,
                        );
                        return;
                    }
                }
            } else if k.eq_ignore_ascii_case("authorization") {
                let val = v.trim();
                let tok = val
                    .strip_prefix("Bearer ")
                    .or_else(|| val.strip_prefix("bearer "))
                    .unwrap_or(val)
                    .trim();
                if !tok.is_empty() {
                    auth_token = Some(tok.to_string());
                }
            } else if k.eq_ignore_ascii_case("x-ce-cap-token") && auth_token.is_none() {
                let tok = v.trim();
                if !tok.is_empty() {
                    auth_token = Some(tok.to_string());
                }
            }
        }
    }

    // CRITICAL-LIVE-1: Reject non-loopback LAN callers on ALL owner-control & mutating routes BEFORE reading body!
    if !is_loopback && !is_lan_public_route(method, path) {
        write_http(
            stream,
            status_line(403),
            "application/json",
            br#"{"ok":false,"error":"forbidden: owner-control endpoint restricted to loopback (127.0.0.1)"}"#,
        );
        return;
    }

    // Stream body incrementally (never pre-allocate 1 MiB upfront on a stalled slowloris socket!)
    let mut body = Vec::with_capacity(content_len.min(8192));
    if content_len > 0 {
        let mut limited = reader.take(content_len as u64);
        if limited.read_to_end(&mut body).is_err() || body.len() < content_len {
            write_http(
                stream,
                status_line(408),
                "application/json",
                br#"{"ok":false,"error":"incomplete or timed-out request body"}"#,
            );
            return;
        }
    }

    if (method == "GET" || method == "HEAD") && path.starts_with("/sites/") {
        if let Some((ctype, bytes)) = serve_built_site(&store, path) {
            if method == "HEAD" {
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
                    bytes.len()
                );
                let mut s = stream;
                let _ = s.write_all(header.as_bytes());
                let _ = s.flush();
            } else {
                write_http(stream, "200 OK", ctype, &bytes);
            }
        } else {
            write_http(stream, "404 Not Found", "text/plain; charset=utf-8", b"Site not found");
        }
        return;
    }

    match (method, path) {
        ("OPTIONS", _) => write_http(stream, "204 No Content", "text/plain", b""),
        ("GET", "/") | ("GET", "/index.html") => {
            let html = render_html(&store);
            write_http(stream, "200 OK", "text/html; charset=utf-8", html.as_bytes());
        }
        ("GET", "/api/health") => {
            let v = serde_json::json!({
                "status": "ok",
                "service": "ce-market",
                "capabilities": ["market.catalog", "ui.market", "ui.home", "games.launcher", "ce://sites/host"],
                "ephemeral_port": port,
                "node_id": store.node_id,
                "items": store.list().len(),
            });
            write_http(stream, "200 OK", "application/json", v.to_string().as_bytes());
        }
        ("GET", "/api/network/status") => {
            let json = serde_json::to_string_pretty(&probe_network_status(&store)).unwrap_or_else(|_| "{}".into());
            write_http(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("GET", "/api/profile") => {
            let prof = store.load_profile();
            let token_masked = mask_secret(&prof.mesh_token);
            let v = serde_json::json!({
                "node_id": store.node_id,
                "hostname": detect_hostname(),
                "owner_handle": prof.owner_handle,
                "owner_name": prof.owner_name,
                "org": prof.org,
                "location": prof.location,
                "mpesa": prof.mpesa,
                "host_price_kes": prof.host_price_kes,
                "mesh_token_configured": !store.effective_mesh_token().is_empty(),
                "mesh_token_masked": token_masked,
                "beacon": lock_or_recover(&store.beacon_state).clone()
            });
            write_http(stream, "200 OK", "application/json", v.to_string().as_bytes());
        }
        ("POST", "/api/profile") => {
            let v = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
            match store.save_profile(&v) {
                Ok(prof) => {
                    // Immediately re-register this laptop with ce://comms/nodes.register in background
                    let st_bg = Arc::clone(&store);
                    thread::spawn(move || {
                        let _ = send_mesh_beacon(&st_bg, port);
                    });
                    let resp = serde_json::json!({
                        "ok": true,
                        "node_id": store.node_id,
                        "owner_handle": prof.owner_handle,
                        "owner_name": prof.owner_name,
                        "org": prof.org,
                        "location": prof.location,
                        "mpesa": prof.mpesa,
                        "host_price_kes": prof.host_price_kes,
                        "mesh_token_configured": !store.effective_mesh_token().is_empty()
                    });
                    write_http(stream, "200 OK", "application/json", resp.to_string().as_bytes());
                }
                Err(e) => {
                    let st = err_status_for_write(&e);
                    let err = serde_json::json!({"ok": false, "error": e}).to_string();
                    write_http(stream, st, "application/json", err.as_bytes());
                }
            }
        }
        ("GET", "/api/mesh/fleet") => {
            let json = serde_json::to_string_pretty(&fetch_mesh_fleet(&store, port)).unwrap_or_else(|_| "{}".into());
            write_http(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("POST", "/api/mesh/beacon") => {
            let st = send_mesh_beacon(&store, port);
            let resp = serde_json::json!({ "ok": true, "beacon": st });
            write_http(stream, "200 OK", "application/json", resp.to_string().as_bytes());
        }
        ("GET", "/api/auth-policy") => {
            let json = serde_json::to_string_pretty(&store.auth_policy_json()).unwrap_or_else(|_| "{}".into());
            write_http(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("POST", "/api/auth-policy") => {
            let v = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
            match store.save_auth_policy(&v) {
                Ok(resp) => write_http(stream, "200 OK", "application/json", resp.to_string().as_bytes()),
                Err(e) => {
                    let st = err_status_for_write(&e);
                    let err = serde_json::json!({"ok": false, "error": e}).to_string();
                    write_http(stream, st, "application/json", err.as_bytes());
                }
            }
        }
        ("POST", "/api/auth-policy/test-approval") => {
            let v = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
            let decision = v.get("decision").and_then(|s| s.as_str()).unwrap_or("approve");
            let resp = serde_json::json!({
                "ok": true,
                "mode": "approval_button",
                "password_required": false,
                "decision": decision,
                "timestamp": now_unix()
            });
            write_http(stream, "200 OK", "application/json", resp.to_string().as_bytes());
        }
        ("GET", "/api/registry") => {
            let json = serde_json::to_string_pretty(&store.list_registry()).unwrap_or_else(|_| "[]".into());
            write_http(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("GET", "/api/catalog") => {
            let all = store.list();
            let q = query_param(raw_target, "q").unwrap_or_default();
            let cat = query_param(raw_target, "category");
            let off = query_param(raw_target, "offline")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            let out = if q.is_empty() && cat.is_none() && !off {
                all
            } else {
                catalog::filter_catalog(&all, &q, cat.as_deref(), off)
            };
            let json = serde_json::to_string_pretty(&out).unwrap_or_else(|_| "[]".into());
            write_http(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("GET", "/api/specs") => {
            let json = serde_json::to_string_pretty(&probe_live_specs()).unwrap_or_else(|_| "{}".into());
            write_http(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("GET", "/api/compute/earnings") => {
            let json = serde_json::to_string_pretty(&probe_compute_earnings(&store, port)).unwrap_or_else(|_| "{}".into());
            write_http(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("GET", "/api/search") => {
            let q = query_param(raw_target, "q").unwrap_or_default();
            let json = serde_json::to_string_pretty(&unified_dashboard_search(&store, port, &q)).unwrap_or_else(|_| "{}".into());
            write_http(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("GET", "/api/tokens") => {
            let json = serde_json::to_string_pretty(&canonical_observatory_tokens()).unwrap_or_else(|_| "{}".into());
            write_http(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("GET", "/api/qwen4/status") => {
            let json = serde_json::to_string_pretty(&probe_qwen4_status(&store, port)).unwrap_or_else(|_| "{}".into());
            write_http(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("POST", "/api/qwen4/config") => {
            let v = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
            match store.save_qwen_config(&v) {
                Ok(_) => {
                    let st = probe_qwen4_status(&store, port);
                    write_http(stream, "200 OK", "application/json", st.to_string().as_bytes());
                }
                Err(e) => {
                    let st = err_status_for_write(&e);
                    let err = serde_json::json!({"error": e}).to_string();
                    write_http(stream, st, "application/json", err.as_bytes());
                }
            }
        }
        ("POST", "/api/qwen4/chat") => {
            let v = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
            let prompt = v
                .get("prompt")
                .and_then(|s| s.as_str())
                .unwrap_or_default()
                .trim()
                .to_string();
            if prompt.is_empty() {
                write_http(stream, "400 Bad Request", "application/json", br#"{"error":"empty prompt"}"#);
                return;
            }
            let mode = v.get("mode").and_then(|s| s.as_str());
            let history = v
                .get("messages")
                .and_then(|m| m.as_array())
                .cloned()
                .unwrap_or_default();
            let (backend, reply, latency_ms, _used_live) =
                execute_qwen4_chat(&store, port, &prompt, &history, mode, 1024, None);
            let resp = serde_json::json!({
                "ok": true,
                "backend": backend,
                "reply": reply,
                "latency_ms": latency_ms
            })
            .to_string();
            write_http(stream, "200 OK", "application/json", resp.as_bytes());
        }
        ("POST", "/api/site/build") => {
            let v = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
            let prompt = v.get("prompt").and_then(|s| s.as_str()).unwrap_or("");
            let title = v.get("title").and_then(|s| s.as_str());
            let contact = v.get("contact").and_then(|s| s.as_str());
            match build_and_host_site(&store, port, prompt, title, contact) {
                Ok((meta, latency_ms)) => {
                    let resp = serde_json::json!({
                        "ok": true,
                        "slug": meta.slug,
                        "title": meta.title,
                        "ce_uri": meta.ce_uri,
                        "live_path": meta.live_path,
                        "lan_url": meta.lan_url,
                        "disk_path": meta.disk_path,
                        "generator": meta.generator,
                        "latency_ms": latency_ms
                    })
                    .to_string();
                    write_http(stream, "200 OK", "application/json", resp.as_bytes());
                }
                Err(e) => {
                    let err = serde_json::json!({"ok": false, "error": e}).to_string();
                    write_http(stream, "400 Bad Request", "application/json", err.as_bytes());
                }
            }
        }
        ("POST", "/api/site/list") | ("GET", "/api/site/list") => {
            let json = serde_json::to_string_pretty(&store.list_sites(port)).unwrap_or_else(|_| "[]".into());
            write_http(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("POST", "/api/site/receive") => {
            let v = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
            let (code, resp) = receive_remote_site(&store, port, auth_token.as_deref(), &v);
            write_http(stream, status_line(code), "application/json", resp.to_string().as_bytes());
        }
        ("POST", "/api/site/deploy-remote") => {
            let v = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
            let (code, resp) = deploy_site_remote(&store, port, &v);
            write_http(stream, status_line(code), "application/json", resp.to_string().as_bytes());
        }
        ("POST", "/api/site/open-vscode") => {
            let v = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
            let slug = v.get("slug").and_then(|s| s.as_str()).unwrap_or("");
            if !is_valid_slug(slug) {
                write_http(stream, "400 Bad Request", "application/json", br#"{"ok":false,"error":"invalid slug"}"#);
                return;
            }
            let dir = store.sites_dir.join(slug);
            if !dir.is_dir() {
                write_http(stream, "404 Not Found", "application/json", br#"{"ok":false,"error":"site folder not found"}"#);
                return;
            }
            let dir_str = dir.display().to_string();
            let launched = Command::new("/usr/local/bin/ce-launch-vscode")
                .arg(&dir_str)
                .spawn()
                .or_else(|_| Command::new("code").arg(&dir_str).spawn())
                .or_else(|_| Command::new("codium").arg(&dir_str).spawn())
                .is_ok();
            let msg = if launched {
                format!("Opened {dir_str} in VS Code")
            } else {
                format!("Website saved at {dir_str} (install VS Code via ce://market to edit graphically)")
            };
            let resp = serde_json::json!({"ok": true, "launched": launched, "path": dir_str, "message": msg}).to_string();
            write_http(stream, "200 OK", "application/json", resp.as_bytes());
        }
        ("GET", "/api/comms/status") => {
            let json = serde_json::to_string_pretty(&probe_comms_status(&store, port)).unwrap_or_else(|_| "{}".into());
            write_http(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("POST", "/api/comms/config") => {
            let v = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
            match store.save_comms_config(&v) {
                Ok(_) => {
                    let st = probe_comms_status(&store, port);
                    write_http(stream, "200 OK", "application/json", st.to_string().as_bytes());
                }
                Err(e) => {
                    let st = err_status_for_write(&e);
                    let err = serde_json::json!({"error": e}).to_string();
                    write_http(stream, st, "application/json", err.as_bytes());
                }
            }
        }
        ("POST", "/api/comms/call") => {
            let v = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
            let (code, resp) = forward_comms_ce_call(&store, port, &v);
            write_http(stream, status_line(code), "application/json", resp.to_string().as_bytes());
        }
        ("GET", "/api/games/status") => {
            let json = serde_json::to_string_pretty(&probe_games_status()).unwrap_or_else(|_| "{}".into());
            write_http(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("POST", "/api/games/launch") => {
            let v = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
            let game = v.get("game").and_then(|s| s.as_str()).unwrap_or("emberwild");
            let action = v.get("action").and_then(|s| s.as_str()).unwrap_or("play");
            let safe_game: String = game.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
            let (launched, msg) = if action == "mod" {
                let home = env::var("HOME").unwrap_or_else(|_| "/home/user".into());
                let mod_dir = format!("{home}/Games/{safe_game}");
                let _ = fs::create_dir_all(&mod_dir);
                let _ = Command::new("/usr/local/bin/ce-launch-vscode").arg(&mod_dir).spawn();
                (true, format!("Opened {safe_game} mod folder ({mod_dir}) in VS Code"))
            } else {
                let bin_path = format!("/usr/local/bin/{safe_game}");
                if Path::new(&bin_path).is_file() {
                    let _ = Command::new("/usr/local/bin/ce-gpu-run").arg(&bin_path).spawn();
                    (true, format!("Launched {safe_game} with Mesa/Vulkan GPU offload"))
                } else {
                    (false, format!("{safe_game} native binary not yet synced — opening Instant Offline Arena (or install via ce://market)!"))
                }
            };
            let resp = serde_json::json!({"ok": true, "launched": launched, "game": safe_game, "action": action, "message": msg}).to_string();
            write_http(stream, "200 OK", "application/json", resp.as_bytes());
        }
        ("POST", "/api/skin") => {
            let skin = serde_json::from_slice::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("skin").and_then(|s| s.as_str()).map(String::from))
                .unwrap_or_default();
            let allowed = [
                "foreman-observatory",
                "obsidian-glass",
                "nairobi-solar",
                "nordic-mono",
                "defab-tactical",
                "shop-host",
                "school-studio",
            ];
            if allowed.contains(&skin.as_str()) {
                let _ = Command::new("/usr/local/bin/ce-wayland-shell")
                    .args(["skin", "set", &skin])
                    .status();
                let resp = serde_json::json!({"ok": true, "skin": skin}).to_string();
                write_http(stream, "200 OK", "application/json", resp.as_bytes());
            } else {
                write_http(stream, "400 Bad Request", "application/json", br#"{"error":"unknown skin"}"#);
            }
        }
        ("POST", "/api/launch-installer") => {
            if Path::new("/usr/bin/calamares").is_file() {
                let _ = Command::new("pkexec").arg("/usr/bin/calamares").spawn();
            } else if Path::new("/usr/local/bin/ce-installer").is_file() {
                let _ = Command::new("xfce4-terminal")
                    .args(["--fullscreen", "-e", "/usr/local/bin/ce-installer wizard"])
                    .spawn();
            }
            write_http(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/share") => match serde_json::from_slice::<SharePayload>(&body) {
            Ok(payload) => match store.share(payload) {
                Ok(item) => {
                    let json = serde_json::to_string(&item).unwrap();
                    write_http(stream, "201 Created", "application/json", json.as_bytes());
                }
                Err(e) => {
                    let json = serde_json::json!({"error": e}).to_string();
                    write_http(stream, "400 Bad Request", "application/json", json.as_bytes());
                }
            },
            Err(e) => {
                let json = serde_json::json!({"error": format!("invalid json: {e}")}).to_string();
                write_http(stream, "400 Bad Request", "application/json", json.as_bytes());
            }
        },
        ("POST", "/api/install") => match serde_json::from_slice::<InstallPayload>(&body) {
            Ok(req) => match store.install_item(&req.id) {
                Ok(receipt) => write_http(stream, "200 OK", "application/json", receipt.to_string().as_bytes()),
                Err(e) => {
                    let json = serde_json::json!({"error": e}).to_string();
                    write_http(stream, "404 Not Found", "application/json", json.as_bytes());
                }
            },
            Err(e) => {
                let json = serde_json::json!({"error": format!("invalid json: {e}")}).to_string();
                write_http(stream, "400 Bad Request", "application/json", json.as_bytes());
            }
        },
        _ => write_http(stream, "404 Not Found", "application/json", br#"{"error":"not found"}"#),
    }
}

fn resolve_capability(registry_dir: &Path, capability: &str) -> Option<String> {
    let p = registry_dir.join(format!("{capability}.cell.json"));
    if let Ok(raw) = fs::read_to_string(&p) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(ep) = v.get("endpoint").and_then(|e| e.as_str()) {
                return Some(ep.to_string());
            }
        }
    }
    let norm = normalize_ce_uri(capability);
    discover_ce_capability(registry_dir, &[norm.as_str(), capability], None).map(|c| c.endpoint)
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut bind_addr = "127.0.0.1:0".to_string();
    let mut data_dir = PathBuf::from("/var/lib/ce-os/market");
    let mut registry_dir = PathBuf::from("/run/ce-os/cell-registry");
    let mut sites_dir = default_sites_dir();
    let mut resolve_cap: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--bind" => {
                i += 1;
                if let Some(v) = args.get(i) { bind_addr = v.clone(); }
            }
            "--data-dir" => {
                i += 1;
                if let Some(v) = args.get(i) { data_dir = PathBuf::from(v); }
            }
            "--registry-dir" => {
                i += 1;
                if let Some(v) = args.get(i) { registry_dir = PathBuf::from(v); }
            }
            "--sites-dir" => {
                i += 1;
                if let Some(v) = args.get(i) { sites_dir = PathBuf::from(v); }
            }
            "--resolve" => {
                i += 1;
                if let Some(v) = args.get(i) { resolve_cap = Some(v.clone()); }
            }
            "--print-catalog" => {
                let store = MarketStore::open_with_sites(data_dir, registry_dir, sites_dir);
                println!("{}", serde_json::to_string_pretty(&store.list()).unwrap());
                return;
            }
            "-h" | "--help" => {
                println!(
                    "ce-market 0.4.0 — ce-net Cockpit: 3-Step Tutorial, Qwen 4 + Website Builder (ce://site/*), ce.comms & Emberwild\n\
                     USAGE:\n\
                       ce-market [--bind 127.0.0.1:0] [--data-dir <dir>] [--registry-dir <dir>] [--sites-dir <dir>]\n\
                       ce-market --resolve <capability-or-ce-uri> [--registry-dir <dir>]\n\
                       ce-market --print-catalog"
                );
                return;
            }
            _ => {}
        }
        i += 1;
    }

    if let Some(cap) = resolve_cap {
        if let Some(ep) = resolve_capability(&registry_dir, &cap) {
            println!("{ep}");
            return;
        }
        std::process::exit(1);
    }

    let store = Arc::new(MarketStore::open_with_sites(data_dir, registry_dir, sites_dir));
    let listener = TcpListener::bind(&bind_addr)
        .unwrap_or_else(|e| panic!("[ce-market] failed to bind {bind_addr}: {e}"));
    let actual_port = listener.local_addr().unwrap().port();
    store.announce_capabilities(actual_port);
    // Re-register any existing built sites in ~/Sites on startup so all 50 laptops see them!
    for site in store.list_sites(actual_port) {
        store.register_site_cell(&site, actual_port);
    }
    // Start lightweight 60s background mesh beacon (registers into ce://comms/nodes.register)
    spawn_mesh_beacon_thread(Arc::clone(&store), actual_port);
    println!(
        "[ce-market] Live on ephemeral port {actual_port} (registry={}, sites={})",
        store.registry_dir.display(),
        store.sites_dir.display()
    );

    for incoming in listener.incoming().flatten() {
        match ConnGuard::try_acquire() {
            Some(guard) => {
                let st = Arc::clone(&store);
                thread::spawn(move || {
                    let _guard = guard;
                    handle_client(incoming, st, actual_port);
                });
            }
            None => {
                let _ = incoming.set_write_timeout(Some(Duration::from_secs(2)));
                write_http(
                    incoming,
                    status_line(503),
                    "application/json",
                    br#"{"ok":false,"error":"server busy (max concurrent connections reached)"}"#,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpStream;

    fn read_http_req(s: &mut TcpStream) -> (String, String) {
        let mut reader = BufReader::new(s.try_clone().unwrap());
        let mut req_line = String::new();
        let _ = reader.read_line(&mut req_line);
        let mut content_len: usize = 0;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                if k.eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
        }
        let mut body = vec![0u8; content_len];
        if content_len > 0 {
            let _ = reader.read_exact(&mut body);
        }
        (req_line, String::from_utf8_lossy(&body).into_owned())
    }

    #[test]
    fn emergent_discovery_real_comms_and_website_builder_host_work() {
        let base = env::temp_dir().join(format!("ce-market-p4-test-{}", now_unix()));
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("data");
        let reg_dir = base.join("registry");
        let sites_dir = base.join("sites");
        fs::create_dir_all(&reg_dir).unwrap();
        #[cfg(unix)]
        let _ = fs::set_permissions(&reg_dir, fs::Permissions::from_mode(0o700));

        // 1. Mock emergent ce.comms cell (POST /ce/call)
        let comms_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let comms_port = comms_listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for _ in 0..4 {
                if let Ok((mut s, _)) = comms_listener.accept() {
                    let (req_line, body) = read_http_req(&mut s);
                    assert!(req_line.contains("POST /ce/call"));
                    if body.contains("ce://comms/contacts") {
                        write_http(
                            s,
                            "200 OK",
                            "application/json",
                            br#"{"ok":true,"cap":"ce://comms/contacts","contacts":[{"handle":"leif"}]}"#,
                        );
                    } else {
                        write_http(s, "200 OK", "application/json", br#"{"ok":true}"#);
                    }
                }
            }
        });
        let comms_reg = reg_dir.join("ce.comms.cell.json");
        fs::write(
            &comms_reg,
            serde_json::json!({
                "schema": "ce-cell-registry/v1",
                "cell": "ce.comms",
                "ce_uri": "ce://comms/hub",
                "endpoint": format!("http://127.0.0.1:{comms_port}"),
                "rpc_endpoint": format!("http://127.0.0.1:{comms_port}/ce/call"),
                "capabilities": ["ce://comms/hub", "ce://comms/send", "ce://comms/contacts"]
            })
            .to_string(),
        )
        .unwrap();
        #[cfg(unix)]
        let _ = fs::set_permissions(&comms_reg, fs::Permissions::from_mode(0o600));

        // 2. Mock emergent ce://llm/qwen4-api cell returning HTML5 site!
        let qwen_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let qwen_port = qwen_listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for _ in 0..4 {
                if let Ok((mut s, _)) = qwen_listener.accept() {
                    let (req_line, _body) = read_http_req(&mut s);
                    if req_line.contains("/v1/models") {
                        write_http(
                            s,
                            "200 OK",
                            "application/json",
                            br#"{"data":[{"id":"qwen/qwen4-35b-a3b"}]}"#,
                        );
                    } else {
                        let body = serde_json::json!({
                            "choices": [{
                                "message": {
                                    "content": "<!doctype html><html><head><title>Nairobi Solar Shop</title></head><body><h1>Nairobi Solar Shop</h1><p>Clean solar kits across Kenya — Powered by ce-net (ce://site/nairobi-solar-shop)</p></body></html>"
                                }
                            }]
                        })
                        .to_string();
                        write_http(s, "200 OK", "application/json", body.as_bytes());
                    }
                }
            }
        });
        let qwen_reg = reg_dir.join("ai.api.qwen4.cell.json");
        fs::write(
            &qwen_reg,
            serde_json::json!({
                "schema": "ce-cell-registry/v1",
                "cell": "ai.api.qwen4",
                "ce_uri": "ce://llm/qwen4-api",
                "endpoint": format!("http://127.0.0.1:{qwen_port}"),
                "model": "qwen/qwen4-35b-a3b"
            })
            .to_string(),
        )
        .unwrap();
        #[cfg(unix)]
        let _ = fs::set_permissions(&qwen_reg, fs::Permissions::from_mode(0o600));

        let store = MarketStore::open_with_sites(data_dir, reg_dir.clone(), sites_dir.clone());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        store.announce_capabilities(port);

        // Verify Qwen 4 auto-discovery
        let qst = probe_qwen4_status(&store, port);
        assert_eq!(qst["ready"], true);
        assert_eq!(qst["api_ready"], true);
        assert_eq!(qst["api_base_url"], format!("http://127.0.0.1:{qwen_port}"));

        // Verify real ce.comms POST /ce/call forwarding
        let (code, rpc_resp) = forward_comms_ce_call(
            &store,
            port,
            &serde_json::json!({"cap": "cell://comms/contacts"}),
        );
        assert_eq!(code, 200);
        assert_eq!(rpc_resp["ok"], true);

        // Verify Website Builder (POST /api/site/build -> ~/Sites/<slug>/index.html + ce://site/<slug> registration)
        let (meta, _ms) = build_and_host_site(
            &store,
            port,
            "Build a website for Nairobi Solar Shop selling home solar kits and batteries with M-Pesa payment",
            None,
            Some("0712 345 678"),
        )
        .expect("site build should succeed");
        assert_eq!(meta.title, "Nairobi Solar Shop");
        assert_eq!(meta.slug, "nairobi-solar-shop");
        assert_eq!(meta.ce_uri, "ce://site/nairobi-solar-shop");
        assert!(sites_dir.join("nairobi-solar-shop/index.html").is_file());
        assert!(reg_dir.join("site.nairobi-solar-shop.cell.json").is_file());

        // Verify POST /api/site/list + GET /sites/nairobi-solar-shop/
        let listed = store.list_sites(port);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].slug, "nairobi-solar-shop");

        let (ctype, served) = serve_built_site(&store, "/sites/nairobi-solar-shop/").expect("serve live site");
        assert!(ctype.starts_with("text/html"));
        let html_str = String::from_utf8_lossy(&served);
        assert!(html_str.contains("Nairobi Solar Shop"));
        // Verify path traversal is strictly rejected
        assert!(serve_built_site(&store, "/sites/../../etc/passwd").is_none());

        // Verify HTTP serving of GET /sites/nairobi-solar-shop/
        let st_arc = Arc::new(store);
        let st_bg = Arc::clone(&st_arc);
        thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                handle_client(stream, st_bg, port);
            }
        });
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        client
            .write_all(b"GET /sites/nairobi-solar-shop/ HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut resp = String::new();
        client.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK"));
        assert!(resp.contains("Nairobi Solar Shop"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sha256_known_vector_matches_nist() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"hello world"),
            "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"
        );
    }

    #[test]
    fn cross_laptop_hosting_and_fleet_org_directory_integration() {
        let base = env::temp_dir().join(format!("ce-market-p5-fleet-{}", now_unix()));
        let _ = fs::remove_dir_all(&base);

        // 1. Shared mock ce.comms hub storing registered nodes (ce://comms/nodes.register -> ce://comms/nodes)
        //    and hosted mesh sites (ce://comms/sites.register -> ce://comms/sites)
        let hub_nodes: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
        let hub_sites: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
        let hub_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let hub_port = hub_listener.local_addr().unwrap().port();
        {
            let nodes_arc = Arc::clone(&hub_nodes);
            let sites_arc = Arc::clone(&hub_sites);
            thread::spawn(move || {
                for stream in hub_listener.incoming().flatten() {
                    let mut s = stream;
                    let (_line, body) = read_http_req(&mut s);
                    let req: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
                    let cap = req.get("cap").and_then(|v| v.as_str()).unwrap_or("");
                    let reply = match cap {
                        "ce://comms/nodes.register" => {
                            let nid = req.get("node_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                            let mut guard = nodes_arc.lock().unwrap();
                            guard.retain(|n| n.get("node_id").and_then(|v| v.as_str()) != Some(&nid));
                            guard.push(req.clone());
                            serde_json::json!({ "ok": true, "registered": nid })
                        }
                        "ce://comms/nodes" => {
                            let guard = nodes_arc.lock().unwrap();
                            serde_json::json!({ "ok": true, "nodes": *guard })
                        }
                        "ce://comms/sites.register" => {
                            let key = format!(
                                "{}@{}",
                                req.get("slug").and_then(|v| v.as_str()).unwrap_or(""),
                                req.get("host_node_id").and_then(|v| v.as_str()).unwrap_or("")
                            );
                            let mut guard = sites_arc.lock().unwrap();
                            guard.retain(|x| {
                                format!(
                                    "{}@{}",
                                    x.get("slug").and_then(|v| v.as_str()).unwrap_or(""),
                                    x.get("host_node_id").and_then(|v| v.as_str()).unwrap_or("")
                                ) != key
                            });
                            guard.push(req.clone());
                            serde_json::json!({ "ok": true, "registered_site": key })
                        }
                        "ce://comms/sites" => {
                            let guard = sites_arc.lock().unwrap();
                            serde_json::json!({ "ok": true, "sites": *guard })
                        }
                        _ => serde_json::json!({ "ok": true, "cap": cap }),
                    };
                    write_http(s, "200 OK", "application/json", reply.to_string().as_bytes());
                }
            });
        }

        // Helper to write ce.comms.cell.json pointing at our mock hub
        let write_comms_reg = |reg_dir: &Path| {
            fs::create_dir_all(reg_dir).unwrap();
            #[cfg(unix)]
            let _ = fs::set_permissions(reg_dir, fs::Permissions::from_mode(0o700));
            let p = reg_dir.join("ce.comms.cell.json");
            fs::write(
                &p,
                serde_json::json!({
                    "schema": "ce-cell-registry/v1",
                    "cell": "ce.comms",
                    "ce_uri": "ce://comms/hub",
                    "endpoint": format!("http://127.0.0.1:{hub_port}"),
                    "rpc_endpoint": format!("http://127.0.0.1:{hub_port}/ce/call"),
                    "capabilities": ["ce://comms/hub", "ce://comms/nodes.register", "ce://comms/nodes", "ce://comms/sites.register", "ce://comms/sites"]
                })
                .to_string(),
            )
            .unwrap();
            #[cfg(unix)]
            let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
        };

        // 2. Spin up Laptop A (Nairobi Solar Student) and Laptop B (Mombasa Tech Hub Host)
        let reg_a = base.join("a/reg");
        let reg_b = base.join("b/reg");
        write_comms_reg(&reg_a);
        write_comms_reg(&reg_b);

        let mut store_a = MarketStore::open_with_sites(base.join("a/data"), reg_a, base.join("a/sites"));
        store_a.node_id = "nodekey:laptop-a-nairobi".into();
        let mut store_b = MarketStore::open_with_sites(base.join("b/data"), reg_b.clone(), base.join("b/sites"));
        store_b.node_id = "nodekey:laptop-b-mombasa".into();

        let shared_token = "cecap1_kenya_fleet_host_token_2026";
        store_a
            .save_profile(&serde_json::json!({
                "owner_handle": "amina-solar",
                "owner_name": "Amina Wanjiku",
                "org": "Nairobi Solar Youth",
                "location": "Nairobi, Kenya",
                "mpesa": "0712 345 678",
                "host_price_kes": 0,
                "mesh_token": shared_token
            }))
            .unwrap();
        store_b
            .save_profile(&serde_json::json!({
                "owner_handle": "david-mombasa",
                "owner_name": "David Ochieng",
                "org": "Mombasa Tech Hub",
                "location": "Mombasa, Kenya",
                "mpesa": "0722 888 999",
                "host_price_kes": 50,
                "mesh_token": shared_token
            }))
            .unwrap();

        let listener_a = TcpListener::bind("127.0.0.1:0").unwrap();
        let port_a = listener_a.local_addr().unwrap().port();
        let listener_b = TcpListener::bind("127.0.0.1:0").unwrap();
        let port_b = listener_b.local_addr().unwrap().port();

        let arc_a = Arc::new(store_a);
        let arc_b = Arc::new(store_b);
        {
            let st = Arc::clone(&arc_a);
            thread::spawn(move || {
                for incoming in listener_a.incoming().flatten() {
                    let s2 = Arc::clone(&st);
                    thread::spawn(move || handle_client(incoming, s2, port_a));
                }
            });
        }
        {
            let st = Arc::clone(&arc_b);
            thread::spawn(move || {
                for incoming in listener_b.incoming().flatten() {
                    let s2 = Arc::clone(&st);
                    thread::spawn(move || handle_client(incoming, s2, port_b));
                }
            });
        }

        // 3. Fire beacons on BOTH Laptop A and Laptop B -> prove ce://comms/nodes.register works
        let ba = send_mesh_beacon(&arc_a, port_a);
        let bb = send_mesh_beacon(&arc_b, port_b);
        assert!(ba.last_ok, "Laptop A beacon failed: {}", ba.last_status);
        assert!(bb.last_ok, "Laptop B beacon failed: {}", bb.last_status);

        // 4. Laptop A writes a built website locally (atomic + SHA-256)
        let site_html = "<!doctype html><html><head><title>Nairobi Solar Shop</title></head><body><h1>Nairobi Solar Shop</h1><p>Hosted across ce-net laptops!</p></body></html>";
        let expected_sha = sha256_hex(site_html.as_bytes());
        let site_dir_a = base.join("a/sites/nairobi-solar-shop");
        fs::create_dir_all(&site_dir_a).unwrap();
        fs::write(site_dir_a.join("index.html"), site_html).unwrap();

        // 5. Security checks on Laptop B POST /api/site/receive:
        //    (a) Missing token -> 401
        let recv_url_b = format!("http://127.0.0.1:{port_b}/api/site/receive");
        let (c_unauth, _) = post_json_ureq(
            &recv_url_b,
            &serde_json::json!({"slug":"nairobi-solar-shop","html":site_html}),
            None,
        )
        .unwrap();
        assert_eq!(c_unauth, 401);

        //    (b) Wrong token -> 403
        let (c_wrong, _) = post_json_ureq(
            &recv_url_b,
            &serde_json::json!({"slug":"nairobi-solar-shop","html":site_html}),
            Some("wrong-token"),
        )
        .unwrap();
        assert_eq!(c_wrong, 403);

        //    (c) Bad slug traversal -> 400
        let (c_badslug, _) = post_json_ureq(
            &recv_url_b,
            &serde_json::json!({"slug":"../etc","html":site_html}),
            Some(shared_token),
        )
        .unwrap();
        assert_eq!(c_badslug, 400);

        //    (d) Oversized HTML (> 512 KiB) -> 413
        let big_html = "a".repeat(MAX_REMOTE_SITE_BYTES + 16);
        let (c_big, _) = post_json_ureq(
            &recv_url_b,
            &serde_json::json!({"slug":"too-large","html":big_html}),
            Some(shared_token),
        )
        .unwrap();
        assert_eq!(c_big, 413);

        // 6. Real Cross-Laptop Hosting: Laptop A calls POST /api/site/deploy-remote -> Laptop B!
        let deploy_url_a = format!("http://127.0.0.1:{port_a}/api/site/deploy-remote");
        let (c_dep, dep_resp) = post_json_ureq(
            &deploy_url_a,
            &serde_json::json!({
                "slug": "nairobi-solar-shop",
                "target_endpoint": format!("http://127.0.0.1:{port_b}"),
                "target_node_id": "nodekey:laptop-b-mombasa"
            }),
            None,
        )
        .unwrap();
        assert_eq!(c_dep, 200, "deploy failed: {dep_resp}");
        assert_eq!(dep_resp["ok"], true);
        assert_eq!(dep_resp["verified_sha256"], true);
        assert_eq!(dep_resp["sha256"], expected_sha);
        assert_eq!(dep_resp["comms_announced"], true);
        assert_eq!(dep_resp["host_node_id"], "nodekey:laptop-b-mombasa");

        // Verify Laptop B saved index.html atomically, registered ce://site/nairobi-solar-shop in registry, and serves HTTP 200!
        assert!(base.join("b/sites/nairobi-solar-shop/index.html").is_file());
        assert!(reg_b.join("site.nairobi-solar-shop.cell.json").is_file());
        let served_b = http_agent()
            .get(&format!("http://127.0.0.1:{port_b}/sites/nairobi-solar-shop/"))
            .call()
            .expect("GET Laptop B hosted site")
            .into_string()
            .unwrap();
        assert_eq!(sha256_hex(served_b.as_bytes()), expected_sha);

        // 7. Verify Fleet People/Orgs & Hosted Sites Directory via GET http://LaptopA/api/mesh/fleet
        let fleet_text = http_agent()
            .get(&format!("http://127.0.0.1:{port_a}/api/mesh/fleet"))
            .call()
            .expect("GET /api/mesh/fleet")
            .into_string()
            .unwrap();
        let fleet: serde_json::Value = serde_json::from_str(&fleet_text).unwrap();
        assert_eq!(fleet["ok"], true);
        assert_eq!(fleet["nodes_count"], 2);
        let nodes = fleet["nodes"].as_array().unwrap();
        assert!(nodes.iter().any(|n| n["owner_name"] == "Amina Wanjiku" && n["org"] == "Nairobi Solar Youth"));
        assert!(nodes.iter().any(|n| n["owner_name"] == "David Ochieng" && n["org"] == "Mombasa Tech Hub" && n["host_price_kes"] == 50));
        let sites = fleet["sites"].as_array().unwrap();
        assert!(sites.iter().any(|s| s["ce_uri"] == "ce://site/nairobi-solar-shop" && s["host_node_id"] == "nodekey:laptop-b-mombasa" && s["sha256"] == expected_sha));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn auth_policy_defaults_passwordless_approval_button_and_optional_password_toggle() {
        let base = env::temp_dir().join(format!("ce-market-auth-policy-{}", now_unix()));
        let _ = fs::remove_dir_all(&base);
        let policy_file = base.join("etc-ce-os/auth-policy.json");
        fs::create_dir_all(policy_file.parent().unwrap()).unwrap();
        fs::write(
            &policy_file,
            r#"{"mode":"approval_button","password_required":false,"password_configurable":true,"autologin":true}"#,
        )
        .unwrap();

        let mut store = MarketStore::open_with_sites(base.join("data"), base.join("reg"), base.join("sites"));
        store.auth_policy_path = policy_file.clone();

        // 1. Default policy must be passwordless 1-Click Approval Button
        let def = store.auth_policy_json();
        assert_eq!(def["mode"], "approval_button");
        assert_eq!(def["password_required"], false);
        assert_eq!(def["password_configurable"], true);
        assert_eq!(def["autologin"], true);
        assert_eq!(def["label"], "1-Click Approval Button (Default — No Password Required)");

        // 2. Optional password toggle: reject too-short password
        assert!(store
            .save_auth_policy(&serde_json::json!({
                "mode": "optional_password",
                "password_required": true,
                "password": "123",
                "confirm_password": "123"
            }))
            .is_err());

        // 3. Explicitly opt in to optional password -> policy updates, canonical file has NO plaintext password
        let updated = store
            .save_auth_policy(&serde_json::json!({
                "mode": "optional_password",
                "password_required": true,
                "password": "nairobi-optional-pass",
                "confirm_password": "nairobi-optional-pass"
            }))
            .expect("optional password save should succeed");
        assert_eq!(updated["mode"], "optional_password");
        assert_eq!(updated["password_required"], true);
        let canonical_raw = fs::read_to_string(&policy_file).unwrap();
        assert!(!canonical_raw.contains("nairobi-optional-pass"));
        assert!(canonical_raw.contains("\"password_required\": true"));

        // 4. Switch back to 1-Click Approval Button -> restores password_required=false & autologin=true
        let restored = store
            .save_auth_policy(&serde_json::json!({
                "mode": "approval_button",
                "password_required": false,
                "autologin": true
            }))
            .expect("restore approval_button should succeed");
        assert_eq!(restored["mode"], "approval_button");
        assert_eq!(restored["password_required"], false);
        assert_eq!(restored["autologin"], true);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn catalog_has_100_plus_curated_replacements_and_commercial_search_works() {
        let items = default_catalog();
        assert!(
            items.len() >= 110,
            "expected >= 110 curated apps (105+ open-source replacements + core), got {}",
            items.len()
        );

        // Zero duplicate IDs & every app has complete metadata
        let mut seen = std::collections::HashSet::new();
        for it in &items {
            assert!(seen.insert(it.id.clone()), "duplicate catalog id: {}", it.id);
            assert!(!it.category.is_empty(), "missing category for {}", it.id);
            assert!(!it.replaces_commercial.is_empty(), "missing replaces_commercial for {}", it.id);
            assert!(it.size_mb > 0, "missing size_mb for {}", it.id);
            assert!(!it.install_cmd.is_empty(), "missing install_cmd for {}", it.id);
            assert!(!it.lan_cache_hint.is_empty(), "missing lan_cache_hint for {}", it.id);
        }

        // Commercial-name searches: Photoshop -> GIMP + Krita
        let ps = catalog::filter_catalog(&items, "Photoshop", None, false);
        assert!(ps.iter().any(|i| i.id == "gimp"), "Photoshop search must show GIMP");
        assert!(ps.iter().any(|i| i.id == "krita"), "Photoshop search must show Krita");

        // Word & Excel -> LibreOffice
        let word = catalog::filter_catalog(&items, "Word", None, false);
        assert!(word.iter().any(|i| i.id == "libreoffice"), "Word search must show LibreOffice");
        let excel = catalog::filter_catalog(&items, "Excel", None, false);
        assert!(excel.iter().any(|i| i.id == "libreoffice"), "Excel search must show LibreOffice");

        // AutoCAD -> FreeCAD + LibreCAD
        let acad = catalog::filter_catalog(&items, "AutoCAD", None, false);
        assert!(acad.iter().any(|i| i.id == "freecad"), "AutoCAD search must show FreeCAD");
        assert!(acad.iter().any(|i| i.id == "librecad"), "AutoCAD search must show LibreCAD");

        // Additional commercial checks (Premiere, SolidWorks, Altium, QuickBooks, ArcGIS, MATLAB, Unity)
        assert!(catalog::filter_catalog(&items, "Premiere", None, false).iter().any(|i| i.id == "kdenlive"));
        assert!(catalog::filter_catalog(&items, "SolidWorks", None, false).iter().any(|i| i.id == "freecad"));
        assert!(catalog::filter_catalog(&items, "Altium", None, false).iter().any(|i| i.id == "kicad"));
        assert!(catalog::filter_catalog(&items, "QuickBooks", None, false).iter().any(|i| i.id == "gnucash"));
        assert!(catalog::filter_catalog(&items, "ArcGIS", None, false).iter().any(|i| i.id == "qgis"));
        assert!(catalog::filter_catalog(&items, "MATLAB", None, false).iter().any(|i| i.id == "octave"));
        assert!(catalog::filter_catalog(&items, "Unity", None, false).iter().any(|i| i.id == "godot"));

        // Category filter + offline filter
        let cad_only = catalog::filter_catalog(&items, "", Some("3D, CAD & Electronics"), true);
        assert!(cad_only.len() >= 10);
        assert!(cad_only.iter().all(|i| i.category == "3D, CAD & Electronics" && i.offline_friendly));
    }

    #[test]
    fn unified_dashboard_search_and_compute_earnings_work() {
        let base = env::temp_dir().join(format!("ce-market-p8-dash-{}", now_unix()));
        let _ = fs::remove_dir_all(&base);
        let store = MarketStore::open_with_sites(base.join("data"), base.join("reg"), base.join("sites"));
        store
            .save_profile(&serde_json::json!({
                "owner_handle": "amina-solar",
                "owner_name": "Amina Wanjiku",
                "org": "Nairobi Solar Youth",
                "location": "Nairobi, Kenya"
            }))
            .unwrap();
        let site_dir = base.join("sites/nairobi-solar-shop");
        fs::create_dir_all(&site_dir).unwrap();
        fs::write(site_dir.join("index.html"), "<html><body><h1>Nairobi Solar Shop</h1></body></html>").unwrap();

        // 1. Compute earnings probe
        let earn = probe_compute_earnings(&store, 41234);
        assert_eq!(earn["ok"], true);
        assert_eq!(earn["ce_uri"], "ce://compute/pool");
        let day = earn["est_kes_per_day"].as_u64().unwrap();
        let mo = earn["est_kes_per_month"].as_u64().unwrap();
        assert!(day >= 60);
        assert_eq!(mo, day * 30);

        // 2. Unified search by commercial name ("Photoshop")
        let s_ps = unified_dashboard_search(&store, 41234, "Photoshop");
        let ps_apps = s_ps["apps"].as_array().unwrap();
        assert!(ps_apps.iter().any(|a| a["id"] == "gimp"));
        assert!(ps_apps.iter().any(|a| a["id"] == "krita"));

        // 3. Unified search across peer laptops/owners/orgs AND hosted sites ("Nairobi")
        let s_nbi = unified_dashboard_search(&store, 41234, "Nairobi");
        assert!(s_nbi["nodes"].as_array().unwrap().iter().any(|n| n["org"] == "Nairobi Solar Youth"));
        assert!(s_nbi["sites"].as_array().unwrap().iter().any(|s| s["ce_uri"] == "ce://site/nairobi-solar-shop"));

        // 4. Rendered dashboard HTML includes all 7 visual action cards + global search box + lowercase ce-net
        let html = render_html(&store);
        assert!(html.contains("globalSearchInput"));
        assert!(html.contains("Ask Qwen 4 AI &amp; Build a Website"));
        assert!(html.contains("121 Free Apps"));
        assert!(html.contains("Mesh Laptops, People &amp; Orgs"));
        assert!(html.contains("Chat, AI Coworkers &amp; M-Pesa"));
        assert!(html.contains("Spare Compute &amp; KES Earnings"));
        assert!(html.contains("Games &amp; Emberwild Studio"));
        assert!(html.contains("Owner Approval &amp; Optional Password"));
        assert!(html.contains("1-Click Approval Active"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn loopback_enforcement_blocks_non_loopback_owner_routes_allows_lan_public() {
        let base = env::temp_dir().join(format!("ce-market-p9-loopback-{}", now_unix()));
        let _ = fs::remove_dir_all(&base);
        let store = Arc::new(MarketStore::open_with_sites(
            base.join("data"),
            base.join("reg"),
            base.join("sites"),
        ));
        let site_dir = base.join("sites/nairobi-solar-shop");
        fs::create_dir_all(&site_dir).unwrap();
        fs::write(site_dir.join("index.html"), "<html><body>Solar Live</body></html>").unwrap();

        // Pure route classification assertions
        assert!(!is_lan_public_route("POST", "/api/profile"));
        assert!(!is_lan_public_route("GET", "/api/profile"));
        assert!(!is_lan_public_route("POST", "/api/auth-policy"));
        assert!(!is_lan_public_route("POST", "/api/comms/config"));
        assert!(!is_lan_public_route("POST", "/api/qwen4/config"));
        assert!(!is_lan_public_route("POST", "/api/site/build"));
        assert!(!is_lan_public_route("POST", "/api/site/deploy-remote"));
        assert!(!is_lan_public_route("POST", "/api/site/open-vscode"));
        assert!(!is_lan_public_route("POST", "/api/install"));
        assert!(is_lan_public_route("GET", "/sites/nairobi-solar-shop/"));
        assert!(is_lan_public_route("GET", "/api/health"));
        assert!(is_lan_public_route("GET", "/api/catalog"));
        assert!(is_lan_public_route("POST", "/api/site/receive"));

        // Live TCP simulation with is_loopback = false (simulating LAN peer 192.168.88.171!)
        let send_as_lan_peer = |raw_req: &[u8]| -> String {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let st = Arc::clone(&store);
            thread::spawn(move || {
                if let Ok((s, _)) = listener.accept() {
                    handle_client_with_peer(s, st, port, false);
                }
            });
            let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
            client.write_all(raw_req).unwrap();
            let mut out = String::new();
            let _ = client.read_to_string(&mut out);
            out
        };

        // 1. Non-loopback POST /api/profile MUST be rejected with 403 Forbidden!
        let r_prof = send_as_lan_peer(
            b"POST /api/profile HTTP/1.1\r\nHost: lan\r\nContent-Length: 24\r\n\r\n{\"owner_name\":\"Attacker\"}",
        );
        assert!(r_prof.starts_with("HTTP/1.1 403 Forbidden"), "got: {r_prof}");

        // 2. Non-loopback POST /api/auth-policy MUST be rejected with 403 Forbidden!
        let r_auth = send_as_lan_peer(
            b"POST /api/auth-policy HTTP/1.1\r\nHost: lan\r\nContent-Length: 48\r\n\r\n{\"mode\":\"optional_password\",\"password\":\"evil123\"}",
        );
        assert!(r_auth.starts_with("HTTP/1.1 403 Forbidden"), "got: {r_auth}");

        // 3. Non-loopback GET /sites/nairobi-solar-shop/ MUST succeed (200 OK)!
        let r_site = send_as_lan_peer(b"GET /sites/nairobi-solar-shop/ HTTP/1.1\r\nHost: lan\r\n\r\n");
        assert!(r_site.starts_with("HTTP/1.1 200 OK"), "got: {r_site}");
        assert!(r_site.contains("Solar Live"));

        // 4. Non-loopback GET /api/health MUST succeed (200 OK)!
        let r_health = send_as_lan_peer(b"GET /api/health HTTP/1.1\r\nHost: lan\r\n\r\n");
        assert!(r_health.starts_with("HTTP/1.1 200 OK"), "got: {r_health}");

        // 5. Non-loopback POST /api/site/receive without token MUST be rejected with 401 Unauthorized!
        let r_recv = send_as_lan_peer(
            b"POST /api/site/receive HTTP/1.1\r\nHost: lan\r\nContent-Length: 31\r\n\r\n{\"slug\":\"x\",\"html\":\"<h1>Hi</h1>\"}",
        );
        assert!(r_recv.starts_with("HTTP/1.1 401 Unauthorized"), "got: {r_recv}");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn atomic_write_preserves_existing_profile_and_mask_handles_multibyte_utf8() {
        let base = env::temp_dir().join(format!("ce-market-p9-atomic-{}", now_unix()));
        let _ = fs::remove_dir_all(&base);
        let store = MarketStore::open_with_sites(base.join("data"), base.join("reg"), base.join("sites"));

        // Multi-byte UTF-8 emoji mesh_token MUST NOT panic!
        assert_eq!(mask_secret("a🔑🔑🔑"), "configured");
        assert_eq!(mask_secret("a🔑🔑🔑🔑🔑🔑🔑🔑z"), "a🔑🔑🔑...🔑🔑z");
        assert_eq!(mask_secret(""), "");

        store
            .save_profile(&serde_json::json!({
                "owner_handle": "wanjiku",
                "owner_name": "Wanjiku Kamau",
                "org": "Nairobi Solar",
                "mpesa": "254712345678",
                "mesh_token": "a🔑🔑🔑"
            }))
            .unwrap();

        let prof_path = base.join("data/user_profile.json");
        assert!(prof_path.is_file());
        // Verify strict 0600 permissions & zero leftover .tmp files
        #[cfg(unix)]
        {
            let mode = fs::metadata(&prof_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "user_profile.json must be 0600");
        }
        let entries: Vec<String> = fs::read_dir(base.join("data"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(!entries.iter().any(|n| n.contains(".tmp.")), "leaked tmp file: {entries:?}");

        // Verify GET /api/profile over HTTP succeeds with multi-byte UTF-8 token (NO PANIC!)
        let st_arc = Arc::new(store);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let st_bg = Arc::clone(&st_arc);
        thread::spawn(move || {
            if let Ok((s, _)) = listener.accept() {
                handle_client(s, st_bg, port);
            }
        });
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        client.write_all(b"GET /api/profile HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        let mut out = String::new();
        client.read_to_string(&mut out).unwrap();
        assert!(out.starts_with("HTTP/1.1 200 OK"), "got: {out}");
        assert!(out.contains("254712345678"));
        assert!(out.contains("\"mesh_token_masked\":\"configured\""));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn corrupt_auth_policy_quarantines_and_fails_closed() {
        let base = env::temp_dir().join(format!("ce-market-p9-corrupt-auth-{}", now_unix()));
        let _ = fs::remove_dir_all(&base);
        let policy_file = base.join("etc-ce-os/auth-policy.json");
        fs::create_dir_all(policy_file.parent().unwrap()).unwrap();
        // Write truncated / corrupted JSON (simulating power-loss mid-write!)
        fs::write(&policy_file, b"{\"mode\":\"optional_password\",\"password_req").unwrap();

        let mut store = MarketStore::open_with_sites(base.join("data"), base.join("reg"), base.join("sites"));
        store.auth_policy_path = policy_file.clone();

        let resp = store.auth_policy_json();
        // MUST fail closed (NOT silently return password_required=false, autologin=true!)
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["corrupt_quarantined"], true);
        assert_eq!(resp["password_required"], true);
        assert_eq!(resp["autologin"], false);
        let qpath = resp["quarantined_path"].as_str().expect("quarantined_path must be set");
        assert!(Path::new(qpath).is_file(), "quarantined backup must exist at {qpath}");
        assert!(!policy_file.exists(), "corrupt original must be moved to quarantine");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn bounded_http_rejects_oversized_headers_and_oversized_body() {
        let base = env::temp_dir().join(format!("ce-market-p9-bounded-{}", now_unix()));
        let _ = fs::remove_dir_all(&base);
        let store = Arc::new(MarketStore::open_with_sites(
            base.join("data"),
            base.join("reg"),
            base.join("sites"),
        ));

        // 1. Oversized 32 KiB header MUST return 431 Request Header Fields Too Large immediately!
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let st1 = Arc::clone(&store);
        thread::spawn(move || {
            if let Ok((s, _)) = listener.accept() {
                handle_client(s, st1, port);
            }
        });
        let mut c1 = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let huge_hdr = format!("GET /api/health HTTP/1.1\r\nX-Evil: {}\r\n\r\n", "A".repeat(32 * 1024));
        let _ = c1.write_all(huge_hdr.as_bytes());
        let mut r1 = String::new();
        let _ = c1.read_to_string(&mut r1);
        assert!(r1.starts_with("HTTP/1.1 431"), "expected 431, got: {r1}");

        // 2. Oversized Content-Length (> 1 MiB) MUST return 413 Payload Too Large!
        let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let port2 = listener2.local_addr().unwrap().port();
        let st2 = Arc::clone(&store);
        thread::spawn(move || {
            if let Ok((s, _)) = listener2.accept() {
                handle_client(s, st2, port2);
            }
        });
        let mut c2 = TcpStream::connect(("127.0.0.1", port2)).unwrap();
        let _ = c2.write_all(b"POST /api/profile HTTP/1.1\r\nHost: localhost\r\nContent-Length: 50000000\r\n\r\n");
        let mut r2 = String::new();
        let _ = c2.read_to_string(&mut r2);
        assert!(r2.starts_with("HTTP/1.1 413"), "expected 413, got: {r2}");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn ce_comms_v032_schema_and_qwen4_capability_announced() {
        let base = env::temp_dir().join(format!("ce-market-e2e-schema-{}", now_unix()));
        let _ = fs::remove_dir_all(&base);
        let reg_dir = base.join("reg");
        let store = MarketStore::open_with_sites(base.join("data"), reg_dir.clone(), base.join("sites"));
        let _ = store.save_profile(&serde_json::json!({
            "owner_handle": "kofi",
            "owner_name": "Kofi Dev",
            "org": "Nairobi Youth Mesh",
            "location": "Nairobi, Kenya",
            "host_price_kes": 75
        }));
        store.announce_capabilities(44123);

        // 1. ui.qwen4.cell.json MUST be announced so ce-launch-qwen4 -> ce-net-browser ce://qwen4 resolves!
        let qwen_ann: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(reg_dir.join("ui.qwen4.cell.json")).expect("ui.qwen4.cell.json written"),
        )
        .unwrap();
        assert_eq!(qwen_ann["cell_uri"], "ce://qwen4");
        assert_eq!(qwen_ann["endpoint"], "http://127.0.0.1:44123");

        // 2. Node beacon MUST include non-empty mesh_ip
        let beacon = build_node_beacon_payload(&store, 44123);
        assert!(
            !beacon["mesh_ip"].as_str().unwrap_or("").is_empty(),
            "mesh_ip must be populated in ce://comms/nodes.register beacon"
        );

        // 3. Site registration payload MUST populate canonical ce.comms v0.3.2 fields
        let meta = BuiltSiteMeta {
            slug: "solar-lab".into(),
            title: "Solar Lab".into(),
            prompt: "test".into(),
            ce_uri: "ce://site/solar-lab".into(),
            live_path: "/sites/solar-lab/".into(),
            lan_url: "http://192.168.88.10:44123/sites/solar-lab/".into(),
            disk_path: "/tmp/index.html".into(),
            generator: "test".into(),
            created_unix: 1,
            sha256: "abc123".into(),
            owner_handle: "kofi".into(),
            owner_name: "Kofi Dev".into(),
            org: "Nairobi Youth Mesh".into(),
        };
        let sp = build_site_comms_payload(&store, &meta, "node-b", &meta.lan_url);
        assert_eq!(sp["access_url"], "ce://site/solar-lab");
        assert_eq!(sp["resolved_endpoint"], "http://192.168.88.10:44123/sites/solar-lab/");
        assert_eq!(sp["builder_handle"], "kofi");
        assert_eq!(sp["builder_org"], "Nairobi Youth Mesh");
        assert_eq!(sp["host_owner_handle"], "kofi");
        assert_eq!(sp["host_org"], "Nairobi Youth Mesh");
        assert_eq!(sp["price_kes"], 75);

        let _ = fs::remove_dir_all(&base);
    }
}
