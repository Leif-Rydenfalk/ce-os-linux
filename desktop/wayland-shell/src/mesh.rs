//! [neon] author: neon
//! Mesh-Native OS Services, Dual `.cell` + Rust Cell Discovery, and Capability-Gated Owner Ceiling Guard.
//!
//! Backwards-compatible dual interoperability:
//! - Connects to live `ce-scale` (`ce-scale status` / `~/.ce-dotcell/run/ce-scale.cap.sock`),
//!   `ce-door`, and sovereign coordination daemons.
//! - Discovers BOTH `.cell` packages (`ce-dotcell` / `.cell/dna.json` / `ce-cell-runner`)
//!   AND native Rust cells (`ce-wire` / `ce-door` / `cell.toml`).
//! - Never fabricates fake RTTs or fake peer claims: if `ce-scale` is unavailable,
//!   reports `MeshSource::Unavailable` honestly.
//! - Every Owner Ceiling mutation (AC-only toggle, CPU/RAM/thermal budget, instant
//!   Pause Compute) MUST pass Ed25519 `ce-cap` verification via `CapabilityGate`.

use crate::cap::{unix_now, CapError, CapabilityGate, CapabilityToken, VerifiedGrant};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum CellPackageFormat {
    /// `.cell/dna.json` (`ce-dot/dna@1`, executed via `ce-cell-runner` / `ce-dotcell`)
    DotCell,
    /// Native Rust `cell.toml` (executed via `ce-door` / `ce-wire` / `ce cell call`)
    RustCell,
    /// Dual package shipping BOTH `.cell/dna.json` and `cell.toml`
    DualInterop,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveredCellOp {
    pub name: String,
    pub capability: String,
    pub needs_scope: String,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveredCell {
    pub id: String,
    pub name: String,
    pub api: String,
    pub version: String,
    pub format: CellPackageFormat,
    pub runtime: String,
    pub entrypoint: String,
    pub manifest_path: PathBuf,
    pub capabilities: Vec<String>,
    pub ops: Vec<DiscoveredCellOp>,
    pub author: String,
}

#[derive(Debug, Deserialize)]
struct DotCellDnaRaw {
    #[serde(default)]
    schema: String,
    #[serde(default)]
    id: String,
    name: String,
    #[serde(default = "default_version")]
    version: String,
    #[serde(default = "default_runtime")]
    runtime: String,
    #[serde(default)]
    entrypoint: String,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    capabilities: Vec<String>,
    #[serde(default)]
    ops: Vec<DotCellOpRaw>,
}

#[derive(Debug, Deserialize)]
struct DotCellOpRaw {
    name: String,
    #[serde(default)]
    capability: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    needs_scope: String,
}

#[derive(Debug, Deserialize)]
struct RustCellTomlRaw {
    cell: RustCellSection,
    #[serde(default)]
    stamp: Option<RustCellStamp>,
}

#[derive(Debug, Deserialize)]
struct RustCellSection {
    api: String,
    name: String,
    #[serde(default = "default_kind")]
    kind: String,
    #[serde(default)]
    crate_name: Option<String>,
    #[serde(rename = "crate", default)]
    crate_field: Option<String>,
    #[serde(default)]
    owner: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RustCellStamp {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    owner: Option<String>,
}

fn default_version() -> String {
    "0.1.0".to_string()
}

fn default_runtime() -> String {
    "ce-cell-runner".to_string()
}

fn default_kind() -> String {
    "function".to_string()
}

/// Discover BOTH `.cell/dna.json` packages AND native Rust `cell.toml` manifests across `search_dirs`.
pub fn discover_cells(search_dirs: &[PathBuf]) -> Vec<DiscoveredCell> {
    let mut by_api: BTreeMap<String, DiscoveredCell> = BTreeMap::new();

    for root in search_dirs {
        if !root.exists() {
            continue;
        }
        scan_cell_dir(root, 0, &mut by_api);
    }

    by_api.into_values().collect()
}

fn scan_cell_dir(dir: &Path, depth: usize, out: &mut BTreeMap<String, DiscoveredCell>) {
    if depth > 3 {
        return;
    }

    let dna_path = dir.join(".cell").join("dna.json");
    let toml_path = dir.join("cell.toml");

    let dot_cell = if dna_path.is_file() {
        parse_dotcell_dna(&dna_path).ok()
    } else {
        None
    };

    let rust_cell = if toml_path.is_file() {
        parse_rust_cell_toml(&toml_path).ok()
    } else {
        None
    };

    match (dot_cell, rust_cell) {
        (Some(mut dc), Some(rc)) => {
            // Dual-format cell! Merge capabilities and mark as DualInterop.
            dc.format = CellPackageFormat::DualInterop;
            for cap in rc.capabilities {
                if !dc.capabilities.contains(&cap) {
                    dc.capabilities.push(cap);
                }
            }
            if dc.api.is_empty() {
                dc.api = rc.api;
            }
            out.insert(dc.api.clone(), dc);
        }
        (Some(dc), None) => {
            out.insert(dc.api.clone(), dc);
        }
        (None, Some(rc)) => {
            out.insert(rc.api.clone(), rc);
        }
        (None, None) => {}
    }

    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if name_str.starts_with('.') || name_str == "target" || name_str == "node_modules" {
                    continue;
                }
                scan_cell_dir(&p, depth + 1, out);
            }
        }
    }
}

pub fn parse_dotcell_dna(path: &Path) -> Result<DiscoveredCell> {
    let raw = fs::read_to_string(path)?;
    let dna: DotCellDnaRaw = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse .cell/dna.json at {}", path.display()))?;
    let api = dna.name.clone();
    let id = if dna.id.is_empty() {
        format!("cell:{}@{}", dna.name, dna.version)
    } else {
        dna.id
    };
    let ops = dna
        .ops
        .into_iter()
        .map(|o| {
            let cap = if o.capability.is_empty() {
                api.clone()
            } else {
                o.capability
            };
            let scope = if o.needs_scope.is_empty() {
                format!("{cap}:{}", o.name)
            } else {
                o.needs_scope
            };
            DiscoveredCellOp {
                name: o.name,
                capability: cap,
                needs_scope: scope,
                summary: o.summary,
            }
        })
        .collect();
    let caps = if dna.capabilities.is_empty() {
        vec![api.clone()]
    } else {
        dna.capabilities
    };
    let schema_tag = if dna.schema.is_empty() {
        dna.runtime
    } else {
        format!("{} ({})", dna.runtime, dna.schema)
    };

    Ok(DiscoveredCell {
        id,
        name: dna.name,
        api,
        version: dna.version,
        format: CellPackageFormat::DotCell,
        runtime: schema_tag,
        entrypoint: dna.entrypoint,
        manifest_path: path.to_path_buf(),
        capabilities: caps,
        ops,
        author: dna.author.unwrap_or_else(|| "unknown".to_string()),
    })
}

pub fn parse_rust_cell_toml(path: &Path) -> Result<DiscoveredCell> {
    let raw = fs::read_to_string(path)?;
    let parsed: RustCellTomlRaw = toml::from_str(&raw)
        .with_context(|| format!("failed to parse cell.toml at {}", path.display()))?;
    let version = parsed
        .stamp
        .as_ref()
        .and_then(|s| s.version.clone())
        .unwrap_or_else(|| "0.1.0".to_string());
    let id = parsed
        .stamp
        .as_ref()
        .and_then(|s| s.id.clone())
        .unwrap_or_else(|| format!("cell:{}", parsed.cell.api));
    let crate_bin = parsed
        .cell
        .crate_field
        .or(parsed.cell.crate_name)
        .unwrap_or_else(|| parsed.cell.name.clone());
    let author = parsed
        .cell
        .owner
        .or_else(|| parsed.stamp.and_then(|s| s.owner))
        .unwrap_or_else(|| "unknown".to_string());

    Ok(DiscoveredCell {
        id,
        name: parsed.cell.name,
        api: parsed.cell.api.clone(),
        version,
        format: CellPackageFormat::RustCell,
        runtime: format!("rust-ce-wire ({})", parsed.cell.kind),
        entrypoint: crate_bin,
        manifest_path: path.to_path_buf(),
        capabilities: vec![parsed.cell.api.clone()],
        ops: vec![DiscoveredCellOp {
            name: "HealthOp".to_string(),
            capability: parsed.cell.api.clone(),
            needs_scope: format!("{}:health", parsed.cell.api),
            summary: "Native Rust ce-wire health check via ce-door".to_string(),
        }],
        author,
    })
}

/// Real `ce-scale status` peer record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MeshPeer {
    pub name: String,
    #[serde(default)]
    pub network_id: String,
    #[serde(default)]
    pub network_kind: String,
    #[serde(default)]
    pub virtual_ip: String,
    #[serde(default)]
    pub fqdn: String,
    #[serde(default)]
    pub node_key: String,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MeshExitNode {
    pub node_name: String,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub latency_ms: Option<f64>,
    #[serde(default)]
    pub country: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MeshServeEndpoint {
    pub id: String,
    pub name: String,
    pub target_kind: String,
    pub target: String,
    pub listen: String,
    #[serde(default)]
    pub allowed_caps: Vec<String>,
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum MeshSource {
    LiveCeScale,
    Unavailable { reason: String },
}

/// Live mesh snapshot returned by `ce-scale`, `ce-door`, and local cell discovery.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeshSnapshot {
    pub source: MeshSource,
    pub node_name: String,
    pub node_key: String,
    pub local_cgnat_ip: String,
    pub up: bool,
    pub pqc_suite: String,
    pub networks_count: usize,
    pub peers_count: usize,
    pub peers: Vec<MeshPeer>,
    pub exit_nodes: Vec<MeshExitNode>,
    pub selected_exit_node: Option<String>,
    pub serves: Vec<MeshServeEndpoint>,
    pub ce_scale_cap_sock_reachable: bool,
    pub ce_door_reachable: bool,
    pub discovered_cells: Vec<DiscoveredCell>,
}

#[derive(Debug, Deserialize)]
struct CeScaleStatusRaw {
    #[serde(default)]
    node_name: String,
    #[serde(default)]
    node_key: String,
    #[serde(default)]
    local_cgnat_ip: String,
    #[serde(default)]
    up: bool,
    #[serde(default)]
    pqc_suite: String,
    #[serde(default)]
    networks_count: usize,
    #[serde(default)]
    peers_count: usize,
    #[serde(default)]
    peers: Vec<MeshPeer>,
    #[serde(default)]
    exit_nodes: Vec<MeshExitNode>,
    #[serde(default)]
    selected_exit_node: Option<String>,
    #[serde(default)]
    serves: Vec<MeshServeEndpoint>,
}

pub fn default_cell_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        dirs.push(home.join(".ce").join("cells"));
        dirs.push(home.join("dev").join("ce-dotcell").join("cells"));
        dirs.push(home.join("dev").join("ce-os-linux").join("desktop").join("wayland-shell"));
    }
    dirs.push(PathBuf::from("/usr/local/share/ce-os/cells"));
    dirs
}

fn probe_unix_socket(path: &Path) -> bool {
    if !path.exists() {
        return false;
    }
    UnixStream::connect(path)
        .map(|s| {
            let _ = s.set_read_timeout(Some(Duration::from_millis(200)));
            true
        })
        .unwrap_or(false)
}

/// Probe live `ce-scale`, `ce-door`, and `.cell` + Rust `cell.toml` registries.
/// Never synthesizes fake peers or fake RTTs.
pub fn probe_live_mesh(extra_cell_dirs: &[PathBuf]) -> MeshSnapshot {
    let mut dirs = default_cell_search_dirs();
    dirs.extend(extra_cell_dirs.iter().cloned());
    let discovered_cells = discover_cells(&dirs);

    let home = std::env::var_os("HOME").map(PathBuf::from);
    let scale_sock_ok = home
        .as_ref()
        .map(|h| probe_unix_socket(&h.join(".ce-dotcell/run/ce-scale.cap.sock")))
        .unwrap_or(false);
    let door_sock_ok = home
        .as_ref()
        .map(|h| {
            probe_unix_socket(&h.join(".ce/door.sock"))
                || probe_unix_socket(&h.join(".local/share/ce/door.sock"))
        })
        .unwrap_or(false);

    let ce_scale_bin = home
        .as_ref()
        .map(|h| h.join(".local/bin/ce-scale"))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("ce-scale"));

    let output = Command::new(&ce_scale_bin).arg("status").output();
    match output {
        Ok(out) if out.status.success() => {
            if let Ok(parsed) = serde_json::from_slice::<CeScaleStatusRaw>(&out.stdout) {
                return MeshSnapshot {
                    source: MeshSource::LiveCeScale,
                    node_name: parsed.node_name,
                    node_key: parsed.node_key,
                    local_cgnat_ip: parsed.local_cgnat_ip,
                    up: parsed.up,
                    pqc_suite: parsed.pqc_suite,
                    networks_count: parsed.networks_count,
                    peers_count: parsed.peers_count,
                    peers: parsed.peers,
                    exit_nodes: parsed.exit_nodes,
                    selected_exit_node: parsed.selected_exit_node,
                    serves: parsed.serves,
                    ce_scale_cap_sock_reachable: scale_sock_ok,
                    ce_door_reachable: door_sock_ok,
                    discovered_cells,
                };
            }
        }
        _ => {}
    }

    let hostname = std::env::var("HOSTNAME")
        .or_else(|_| {
            Command::new("hostname")
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .map(|s| s.trim().to_string())
                .ok_or(())
        })
        .unwrap_or_else(|_| "ce-os-node".to_string());

    MeshSnapshot {
        source: MeshSource::Unavailable {
            reason: "ce-scale CLI/daemon not reachable in current environment".to_string(),
        },
        node_name: hostname,
        node_key: "unregistered".to_string(),
        local_cgnat_ip: "offline".to_string(),
        up: false,
        pqc_suite: "ML-KEM-768+X25519/ML-DSA-65+Ed25519".to_string(),
        networks_count: 0,
        peers_count: 0,
        peers: Vec::new(),
        exit_nodes: Vec::new(),
        selected_exit_node: None,
        serves: Vec::new(),
        ce_scale_cap_sock_reachable: scale_sock_ok,
        ce_door_reachable: door_sock_ok,
        discovered_cells,
    }
}

/// Sovereign Owner Ceiling & Compute Worker Guard state.
///
/// Every mutation requires a cryptographically verified Ed25519 `ce-cap` grant
/// with scope `"os.ceiling"`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OwnerCeilingState {
    pub ac_only: bool,
    pub max_cpu_pct: u8,
    pub max_ram_mb: u32,
    pub max_temp_c: u8,
    pub compute_paused: bool,
    pub last_grant_fingerprint: Option<String>,
    pub updated_at_unix: u64,
}

impl Default for OwnerCeilingState {
    fn default() -> Self {
        Self {
            ac_only: true,
            max_cpu_pct: 65,
            max_ram_mb: 4096,
            max_temp_c: 72,
            compute_paused: false,
            last_grant_fingerprint: None,
            updated_at_unix: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CeilingUpdate {
    pub ac_only: Option<bool>,
    pub max_cpu_pct: Option<u8>,
    pub max_ram_mb: Option<u32>,
    pub max_temp_c: Option<u8>,
    pub compute_paused: Option<bool>,
}

/// Persistent, capability-enforced Owner Ceiling Guard controller.
pub struct OwnerCeilingGuard {
    state_path: PathBuf,
    node_id: String,
    state: OwnerCeilingState,
}

impl OwnerCeilingGuard {
    pub fn load_or_default(state_path: impl Into<PathBuf>, node_id: impl Into<String>) -> Self {
        let path = state_path.into();
        let state = fs::read_to_string(&path)
            .ok()
            .and_then(|s| toml::from_str::<OwnerCeilingState>(&s).ok())
            .unwrap_or_default();
        Self {
            state_path: path,
            node_id: node_id.into(),
            state,
        }
    }

    pub fn state(&self) -> &OwnerCeilingState {
        &self.state
    }

    /// Apply an update ONLY after verifying a real Ed25519 `ce-cap` token for `"os.ceiling"`.
    pub fn apply_with_cap(
        &mut self,
        update: CeilingUpdate,
        token: &CapabilityToken,
        gate: &CapabilityGate,
        now_unix: u64,
    ) -> std::result::Result<VerifiedGrant, CapError> {
        let grant = gate.verify_action(token, "os.ceiling", &self.node_id, now_unix)?;

        if let Some(ac) = update.ac_only {
            self.state.ac_only = ac;
        }
        if let Some(cpu) = update.max_cpu_pct {
            self.state.max_cpu_pct = cpu.clamp(10, 100);
        }
        if let Some(ram) = update.max_ram_mb {
            self.state.max_ram_mb = ram.clamp(512, 524_288);
        }
        if let Some(temp) = update.max_temp_c {
            self.state.max_temp_c = temp.clamp(45, 95);
        }
        if let Some(paused) = update.compute_paused {
            self.state.compute_paused = paused;
        }
        self.state.last_grant_fingerprint = Some(grant.fingerprint.clone());
        self.state.updated_at_unix = if now_unix == 0 { unix_now() } else { now_unix };

        self.persist()?;
        Ok(grant)
    }

    /// 1-click Pause Compute toggle — still strictly capability-gated!
    pub fn set_compute_paused_with_cap(
        &mut self,
        paused: bool,
        token: &CapabilityToken,
        gate: &CapabilityGate,
        now_unix: u64,
    ) -> std::result::Result<VerifiedGrant, CapError> {
        self.apply_with_cap(
            CeilingUpdate {
                ac_only: None,
                max_cpu_pct: None,
                max_ram_mb: None,
                max_temp_c: None,
                compute_paused: Some(paused),
            },
            token,
            gate,
            now_unix,
        )
    }

    fn persist(&self) -> std::result::Result<(), CapError> {
        if let Some(parent) = self.state_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let encoded = toml::to_string_pretty(&self.state)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        fs::write(&self.state_path, encoded)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cap::SovereignIdentity;

    #[test]
    fn owner_ceiling_guard_enforces_ed25519_ce_cap() {
        let id = SovereignIdentity::ephemeral();
        let gate = id.gate();
        let path = std::env::temp_dir().join(format!(
            "ce-os-ceiling-{}.toml",
            rand::random::<u32>()
        ));
        let mut guard = OwnerCeilingGuard::load_or_default(&path, id.node_id());
        let now = 1_800_000_000;

        // Wrong scope token must be rejected
        let wrong_cap = CapabilityToken::mint_root(
            id.signing_key(),
            &id.verifying_key(),
            id.node_id(),
            vec!["os.skin".into()],
            now,
            600,
        );
        assert!(matches!(
            guard.set_compute_paused_with_cap(true, &wrong_cap, &gate, now + 1),
            Err(CapError::ScopeDenied { .. })
        ));
        assert!(!guard.state().compute_paused);

        // Valid os.ceiling capability succeeds and persists
        let valid_cap = CapabilityToken::mint_root(
            id.signing_key(),
            &id.verifying_key(),
            id.node_id(),
            vec!["os.ceiling".into()],
            now,
            600,
        );
        let grant = guard
            .apply_with_cap(
                CeilingUpdate {
                    ac_only: Some(true),
                    max_cpu_pct: Some(50),
                    max_ram_mb: Some(3072),
                    max_temp_c: Some(68),
                    compute_paused: Some(true),
                },
                &valid_cap,
                &gate,
                now + 5,
            )
            .expect("valid ceiling cap succeeds");
        assert_eq!(grant.granted_scope, "os.ceiling");
        assert!(guard.state().compute_paused);
        assert_eq!(guard.state().max_cpu_pct, 50);

        let reloaded = OwnerCeilingGuard::load_or_default(&path, id.node_id());
        assert_eq!(reloaded.state().max_ram_mb, 3072);
        assert!(reloaded.state().compute_paused);
        let _ = fs::remove_file(&path);
    }
}
