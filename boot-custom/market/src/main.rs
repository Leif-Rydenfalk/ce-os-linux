//! [neon] author: neon
//! `ce-market` — Zero-Hardcoded-Endpoint Local + Mesh ce-net Hub, Marketplace,
//! Qwen 4 (`ce://llm/qwen4-local` + `ce://llm/qwen4-api`), real `ce.comms` (`ce://comms/hub`
//! via `POST /ce/call` + `https://coms.ce-net.com`), and Emberwild Games Launcher.
//!
//! Architectural rules:
//! - ZERO hardcoded ports or static localhost server URLs.
//! - Primary discovery is emergent `ce://` `cell.registry` scanning across trusted user/system
//!   dirs (`~/.local/state/cell-registry`, `~/.local/state/ce-os/cell-registry`, `/run/ce-os/cell-registry`).
//! - Persistent `ureq::Agent` HTTP/TLS client (zero per-call subprocess spawning).
//! - Zero duplicate chat backend: COMMS tab wires directly to real `ce.comms` (`POST /ce/call`).

use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CANONICAL_COMMS_WEB: &str = "https://coms.ce-net.com";
const DEFAULT_QWEN4_API_MODEL: &str = "qwen/qwen4-35b-a3b";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarketItem {
    pub id: String,
    pub name: String,
    pub kind: String, // "cell-app" | "capability" | "progress" | "os-skin"
    pub capability: String,
    pub summary: String,
    pub author: String,
    pub cell_uri: String,
    pub github_url: String,
    pub install_cmd: String,
    pub tags: Vec<String>,
    pub updated_unix: u64,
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
    pub source: String,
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

pub struct MarketStore {
    pub data_dir: PathBuf,
    pub registry_dir: PathBuf,
    pub node_id: String,
    pub items: Mutex<Vec<MarketItem>>,
    pub qwen_lock: Mutex<()>,
    pub comms_lock: Mutex<()>,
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
            .timeout_read(Duration::from_secs(30))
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

fn is_safe_endpoint(ep: &str) -> bool {
    let t = ep.trim();
    t.starts_with("https://") || t.starts_with("http://127.0.0.1") || t.starts_with("http://localhost")
}

#[cfg(unix)]
fn is_trusted_registry_path(p: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    if let Ok(meta) = fs::symlink_metadata(p) {
        if meta.file_type().is_symlink() {
            return false;
        }
        // Reject world-writable directories/files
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

/// Emergent `ce://` capability discovery across trusted local/system `cell.registry` directories.
/// Matches `ce_uri`, `cell_uri`, `capability`, or entries inside `capabilities[]`.
/// Never loops back to `self_port` if specified.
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
        for ent in rd.flatten() {
            let p = ent.path();
            if p.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if !is_trusted_registry_path(&p) {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&p) else { continue };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else { continue };

            let mut advertised: Vec<String> = Vec::new();
            for key in ["ce_uri", "cell_uri", "capability"] {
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

            let ep = v
                .get("endpoint")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .trim_end_matches('/')
                .to_string();
            let rpc = v
                .get("rpc_endpoint")
                .and_then(|x| x.as_str())
                .map(|s| s.trim().trim_end_matches('/').to_string())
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
            return Some(DiscoveredCell {
                ce_uri: (*matched_uri).to_string(),
                endpoint: ep,
                rpc_endpoint: rpc,
                source: format!("cell.registry ({})", p.display()),
            });
        }
    }
    None
}

pub fn default_catalog() -> Vec<MarketItem> {
    let ts = 1797398400;
    vec![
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
        },
        MarketItem {
            id: "qwen4-ai-chat".into(),
            name: "Qwen 4 AI Chat (ce://llm/qwen4-local & qwen4-api)".into(),
            kind: "cell-app".into(),
            capability: "ce://llm/qwen4-api".into(),
            summary: "1-click Qwen 4 AI chat for students, builders, and kids — resolves emergent ce://llm/qwen4-local & ce://llm/qwen4-api cells via cell.registry with zero terminal commands.".into(),
            author: "ce-net ai".into(),
            cell_uri: "ce://llm/qwen4-api".into(),
            github_url: "https://github.com/Leif-Rydenfalk/llm-mesh".into(),
            install_cmd: "ce-launch-qwen4".into(),
            tags: vec!["qwen4".into(), "ai".into(), "chat".into(), "llm".into()],
            updated_unix: ts,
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
        },
        MarketItem {
            id: "vscode".into(),
            name: "Visual Studio Code / VSCodium".into(),
            kind: "cell-app".into(),
            capability: "dev.editor".into(),
            summary: "1-click install Visual Studio Code / VSCodium to code, mod Emberwild, and publish .cell apps to ce://market.".into(),
            author: "ce-net dev".into(),
            cell_uri: "ce://vscode".into(),
            github_url: "https://github.com/VSCodium/vscodium".into(),
            install_cmd: "ce app install vscode".into(),
            tags: vec!["vscode".into(), "editor".into(), "ide".into(), "modding".into()],
            updated_unix: ts,
        },
    ]
}

impl MarketStore {
    pub fn open(data_dir: PathBuf, registry_dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&data_dir);
        let _ = fs::create_dir_all(&registry_dir);
        let node_id = fs::read_to_string("/etc/ce-os/identity/node-id")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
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

        Self {
            data_dir,
            registry_dir,
            node_id,
            items: Mutex::new(items),
            qwen_lock: Mutex::new(()),
            comms_lock: Mutex::new(()),
        }
    }

    pub fn load_qwen_config(&self) -> QwenConfig {
        let _g = self.qwen_lock.lock().unwrap();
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
                .or_else(|_| env::var("CE_QWEN_API_KEY"))
                .or_else(|_| env::var("OPENAI_API_KEY"))
            {
                cfg.api_key = k;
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

        let _g = self.qwen_lock.lock().unwrap();
        let p = self.data_dir.join("qwen4_config.json");
        let serialized = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
        fs::write(&p, serialized).map_err(|e| format!("failed to save qwen4 config: {e}"))?;
        #[cfg(unix)]
        {
            let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
        }
        Ok(cfg)
    }

    pub fn load_comms_config(&self) -> CommsConfig {
        let _g = self.comms_lock.lock().unwrap();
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

        let _g = self.comms_lock.lock().unwrap();
        let p = self.data_dir.join("comms_config.json");
        let serialized = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
        fs::write(&p, serialized).map_err(|e| format!("failed to save comms config: {e}"))?;
        #[cfg(unix)]
        {
            let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
        }
        Ok(cfg)
    }

    /// Announce ONLY `ce-market`'s own capabilities (`market.catalog`, `ui.market`, `ui.home`,
    /// `games.launcher`). NEVER overwrites a live `ce.comms` (`ce://comms/hub`) or `qwen4` cell!
    pub fn announce_capabilities(&self, port: u16) {
        let endpoint = format!("http://127.0.0.1:{port}");
        let pid = std::process::id();
        let ts = now_unix();
        let specs = [
            ("market.catalog", "ce://market"),
            ("ui.market", "ce://market"),
            ("ui.home", "ce://home"),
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
            let _ = fs::write(&p, serde_json::to_string_pretty(&ann).unwrap());
        }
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
                    if entry.path().extension().and_then(|e| e.to_str()) == Some("json") {
                        if let Ok(raw) = fs::read_to_string(entry.path()) {
                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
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
        }
        out
    }

    pub fn list(&self) -> Vec<MarketItem> {
        self.items.lock().unwrap().clone()
    }

    pub fn share(&self, payload: SharePayload) -> Result<MarketItem, String> {
        let name = payload.name.trim().to_string();
        let summary = payload.summary.trim().to_string();
        if name.is_empty() || summary.is_empty() {
            return Err("name and summary are required".into());
        }
        let slug: String = name
            .to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>()
            .trim_matches('-')
            .to_string();
        let ts = now_unix();
        let clean_slug = if slug.is_empty() { "item" } else { &slug };
        let id = format!("community-{}-{}", clean_slug, ts % 100_000);
        let github_url = payload
            .github_url
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "https://github.com/Leif-Rydenfalk/ce-os-linux".into());
        let cell_uri = payload
            .cell_uri
            .filter(|s| !s.trim().is_empty())
            .map(|s| normalize_ce_uri(&s))
            .unwrap_or_else(|| format!("ce://{clean_slug}"));
        let capability = payload
            .capability
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("community.{clean_slug}"));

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
        };

        let community_path = self.data_dir.join("community.jsonl");
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&community_path)
            .map_err(|e| format!("failed to persist share: {e}"))?;
        let line = serde_json::to_string(&item).map_err(|e| e.to_string())?;
        writeln!(f, "{line}").map_err(|e| format!("failed to write share: {e}"))?;

        self.items.lock().unwrap().insert(0, item.clone());
        Ok(item)
    }

    pub fn install_item(&self, id: &str) -> Result<serde_json::Value, String> {
        let item = self
            .items
            .lock()
            .unwrap()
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
        fs::write(&receipt_path, serde_json::to_string_pretty(&receipt).unwrap())
            .map_err(|e| format!("failed to write install receipt: {e}"))?;

        if let Some(skin) = item.install_cmd.strip_prefix("ce-wayland-shell skin set ") {
            let _ = Command::new("/usr/local/bin/ce-wayland-shell")
                .args(["skin", "set", skin.trim()])
                .status();
        }
        Ok(receipt)
    }
}

fn post_json_ureq(
    url: &str,
    payload: &serde_json::Value,
    bearer: Option<&str>,
) -> Result<(u16, serde_json::Value), String> {
    let mut req = http_agent()
        .post(url)
        .set("Content-Type", "application/json")
        .set("Accept", "application/json");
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
    let token_masked = if cfg.cap_token.len() > 8 {
        format!("{}...{}", &cfg.cap_token[..4], &cfg.cap_token[cfg.cap_token.len() - 3..])
    } else if !cfg.cap_token.is_empty() {
        "configured".into()
    } else {
        String::new()
    };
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

fn probe_qwen4_status(store: &MarketStore, self_port: u16) -> serde_json::Value {
    let cfg = store.load_qwen_config();
    let local_cell = discover_ce_capability(
        &store.registry_dir,
        &["ce://llm/qwen4-local", "llm.qwen4.local", "llm.qwen4"],
        Some(self_port),
    );
    let api_cell = discover_ce_capability(
        &store.registry_dir,
        &["ce://llm/qwen4-api", "llm.qwen4.api"],
        Some(self_port),
    );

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
                "awaiting ce://llm/qwen4-local".into()
            }
        });

    let api_endpoint = api_cell
        .as_ref()
        .map(|c| c.endpoint.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cfg.api_base_url.clone());
    let api_source = api_cell
        .as_ref()
        .map(|c| c.source.clone())
        .unwrap_or_else(|| {
            if !cfg.api_base_url.is_empty() {
                "configured API endpoint".into()
            } else {
                "awaiting ce://llm/qwen4-api".into()
            }
        });

    let key_masked = if cfg.api_key.len() > 8 {
        format!("{}...{}", &cfg.api_key[..4], &cfg.api_key[cfg.api_key.len() - 3..])
    } else if !cfg.api_key.is_empty() {
        "configured".to_string()
    } else {
        String::new()
    };

    serde_json::json!({
        "mode": cfg.mode,
        "local_ready": !local_endpoint.is_empty(),
        "local_ce_uri": "ce://llm/qwen4-local",
        "local_endpoint": local_endpoint,
        "local_source": local_source,
        "local_model": cfg.local_model,
        "api_ready": !api_endpoint.is_empty(),
        "api_ce_uri": "ce://llm/qwen4-api",
        "api_base_url": api_endpoint,
        "api_source": api_source,
        "api_model": cfg.api_model,
        "api_configured": !cfg.api_key.is_empty() || api_cell.is_some(),
        "api_key_masked": key_masked,
    })
}

fn call_openai_chat_endpoint(
    base_url: &str,
    model: &str,
    messages: &[serde_json::Value],
    bearer: Option<&str>,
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
        "max_tokens": 1024
    });
    let (code, resp) = post_json_ureq(&url, &payload, bearer)?;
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
) -> (String, String, u64) {
    let t0 = Instant::now();
    let cfg = store.load_qwen_config();
    let mode = req_mode.unwrap_or(cfg.mode.as_str());

    let mut messages = vec![serde_json::json!({
        "role": "system",
        "content": "You are Qwen 4 running on ce-os (ce-net). Give clear, helpful, concise answers for builders, students, and gamers. Always spell ce-net lowercase and use canonical ce:// URIs."
    })];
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

    let local_cell = discover_ce_capability(
        &store.registry_dir,
        &["ce://llm/qwen4-local", "llm.qwen4.local", "llm.qwen4"],
        Some(self_port),
    );
    let api_cell = discover_ce_capability(
        &store.registry_dir,
        &["ce://llm/qwen4-api", "llm.qwen4.api"],
        Some(self_port),
    );

    let try_local = || -> Result<(String, String), String> {
        let ep = local_cell
            .as_ref()
            .map(|c| c.endpoint.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| cfg.local_endpoint.clone());
        if ep.is_empty() {
            return Err("No ce://llm/qwen4-local cell announced in cell.registry yet.".into());
        }
        let reply = call_openai_chat_endpoint(&ep, &cfg.local_model, &messages, None)?;
        Ok(("ce://llm/qwen4-local".into(), reply))
    };

    let try_api = || -> Result<(String, String), String> {
        let ep = api_cell
            .as_ref()
            .map(|c| c.endpoint.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| cfg.api_base_url.clone());
        if ep.is_empty() {
            return Err("No ce://llm/qwen4-api cell discovered in cell.registry and no API Base URL configured yet. Click 'Connection Config' above to connect.".into());
        }
        let bearer = if cfg.api_key.is_empty() {
            None
        } else {
            Some(cfg.api_key.as_str())
        };
        let reply = call_openai_chat_endpoint(&ep, &cfg.api_model, &messages, bearer)?;
        Ok(("ce://llm/qwen4-api".into(), reply))
    };

    let (backend, reply) = match mode {
        "local" => match try_local() {
            Ok(pair) => pair,
            Err(err) => (
                "ce://llm/qwen4-local (pending)".into(),
                format!(
                    "{err}\n\nStart a local Qwen 4 cell announcing ce://llm/qwen4-local into cell.registry, or switch to API mode (ce://llm/qwen4-api).\n\nSaved prompt: \"{prompt}\""
                ),
            ),
        },
        "api" => match try_api() {
            Ok(pair) => pair,
            Err(err) => ("ce://llm/qwen4-api (setup)".into(), err),
        },
        _ => {
            if let Ok(pair) = try_local() {
                pair
            } else if let Ok(pair) = try_api() {
                pair
            } else {
                (
                    "ce://llm/qwen4 (awaiting discovery)".into(),
                    format!(
                        "Qwen 4 is ready on ce-os! Emergent discovery checked cell.registry for ce://llm/qwen4-local and ce://llm/qwen4-api.\n\n\
                         • For local offline Qwen 4: join a ce-net GPU peer or start a local cell announcing ce://llm/qwen4-local.\n\
                         • For cloud Qwen 4 API: click 'Connection Config' above to point to a ce://llm/qwen4-api gateway or OpenAI-compatible API endpoint.\n\n\
                         Prompt ready: \"{prompt}\""
                    ),
                )
            }
        }
    };

    (backend, reply, t0.elapsed().as_millis() as u64)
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
    --ground:#070807; --surface:#0d0f0d; --well:#141614; --raise:#1c1f1c;
    --panel:rgba(10,12,10,.88); --ink:#f2f3ef; --ink-2:#8a8f87; --ink-3:#5d625b;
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
  body {{ margin:0; font:400 13px/1.48 var(--sans); background:var(--ground); color:var(--ink); display:grid; grid-template-columns:66px 1fr; overflow-x:hidden; }}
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
  .hdr {{ display:flex; flex-wrap:wrap; align-items:center; justify-content:space-between; gap:10px; padding-bottom:10px; margin-bottom:12px; border-bottom:1px solid var(--line); font:600 10.5px var(--mono); letter-spacing:.09em; color:var(--ink-2); }}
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
  .launch-card h3 {{ margin:0; font:600 15px var(--sans); color:var(--ink); display:flex; align-items:center; justify-content:space-between; }}
  .grid {{ display:grid; grid-template-columns:repeat(auto-fill,minmax(310px,1fr)); gap:10px; }}
  .card {{ background:var(--well); border:1px solid var(--line); border-radius:var(--r); padding:13px 14px; display:flex; flex-direction:column; gap:8px; }}
  .card h3 {{ margin:0; font:600 14px var(--sans); }}
  .kind {{ font:600 10px var(--mono); letter-spacing:.08em; color:var(--acc); }}
  .summary {{ color:var(--ink-2); font-size:12.5px; line-height:1.48; flex:1; }}
  .meta {{ font:400 10px var(--mono); color:var(--ink-3); display:flex; justify-content:space-between; gap:8px; }}
  .actions {{ display:flex; flex-wrap:nowrap; align-items:center; gap:7px; margin-top:4px; }}
  button,.btn {{ cursor:pointer; border-radius:var(--r-sm); padding:6px 11px; font:600 10.5px var(--mono); letter-spacing:.05em; text-decoration:none; border:1px solid var(--line-2); background:var(--raise); color:var(--ink); white-space:nowrap; display:inline-flex; align-items:center; gap:5px; }}
  button.primary,.btn.primary {{ background:var(--acc); color:var(--acc-ink); border-color:var(--acc); }}
  button.primary:hover,.btn.primary:hover {{ background:var(--acc-hi); border-color:var(--acc-hi); }}
  button:hover,.btn:hover {{ border-color:var(--acc); }}
  button.seg {{ padding:5px 9px; font-size:10px; background:var(--well); color:var(--ink-2); }}
  button.seg.active {{ background:var(--acc-soft); border-color:var(--acc); color:var(--acc); }}
  .caps-bar {{ display:flex; flex-wrap:wrap; gap:6px; margin-bottom:10px; }}
  .cap-chip {{ font:500 10px var(--mono); padding:3px 8px; border-radius:var(--r-sm); background:var(--well); border:1px solid var(--line); color:var(--live); }}
  .form-row {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(210px,1fr)); gap:8px; margin-top:8px; }}
  input,select,textarea {{ width:100%; background:var(--ground); color:var(--ink); border:1px solid var(--line-2); border-radius:var(--r-sm); padding:8px 10px; font:400 12.5px var(--mono); }}
  input:focus,select:focus,textarea:focus {{ outline:none; border-color:var(--acc); }}
  /* Qwen 4 Studio */
  .qwen-shell {{ display:flex; flex-direction:column; gap:10px; flex:1; min-height:calc(100vh - 110px); }}
  .qwen-toolbar {{ display:flex; flex-wrap:wrap; align-items:center; justify-content:space-between; gap:8px; }}
  .seg-group {{ display:inline-flex; gap:4px; }}
  .config-drawer {{ background:var(--well); border:1px solid rgba(245,165,36,.35); border-radius:var(--r); padding:12px; display:none; flex-direction:column; gap:8px; }}
  .config-drawer.open {{ display:flex; }}
  .qwen-log {{ flex:1; min-height:360px; max-height:calc(100vh - 300px); overflow-y:auto; background:var(--ground); border:1px solid var(--line); border-radius:var(--r); padding:14px; display:flex; flex-direction:column; gap:10px; }}
  .msg-bubble {{ max-width:86%; padding:10px 13px; border-radius:var(--r); border:1px solid var(--line); background:var(--well); font:400 13px/1.55 var(--sans); white-space:pre-wrap; }}
  .msg-bubble.user {{ align-self:flex-end; background:rgba(245,165,36,.10); border-color:rgba(245,165,36,.42); }}
  .msg-bubble.ai {{ align-self:flex-start; background:var(--surface); border-color:var(--line-2); }}
  .msg-head {{ font:600 10px var(--mono); letter-spacing:.06em; margin-bottom:5px; display:flex; align-items:center; justify-content:space-between; gap:12px; color:var(--ink-2); }}
  .msg-bubble.ai .msg-head {{ color:var(--acc); }}
  .chip-row {{ display:flex; flex-wrap:wrap; gap:6px; }}
  .prompt-chip {{ font:500 11px var(--mono); padding:5px 10px; background:var(--well); border:1px solid var(--line); border-radius:var(--r-sm); color:var(--ink-2); cursor:pointer; }}
  .prompt-chip:hover {{ border-color:var(--acc); color:var(--acc); }}
  /* ce.comms Hub Bridge (real POST /ce/call + coms.ce-net.com) */
  .comms-grid {{ display:grid; grid-template-columns:1.1fr 1.4fr; gap:12px; flex:1; min-height:calc(100vh - 260px); }}
  .comms-log {{ flex:1; min-height:280px; max-height:440px; overflow-y:auto; background:var(--ground); border:1px solid var(--line); border-radius:var(--r); padding:12px; display:flex; flex-direction:column; gap:8px; font:400 12px/1.5 var(--mono); }}
  .rpc-entry {{ padding:9px 11px; background:var(--well); border:1px solid var(--line); border-radius:var(--r-sm); }}
  .rpc-entry .meta {{ margin-bottom:4px; color:var(--acc); }}
  /* Emberwild Hero + Arena */
  .hero-game {{ position:relative; background:radial-gradient(ellipse at 82% 55%, rgba(245,165,36,.20), rgba(13,15,13,.96) 62%), var(--surface); border:1px solid rgba(245,165,36,.42); border-radius:var(--r); padding:20px 22px; display:grid; grid-template-columns:1.5fr 1fr; gap:18px; align-items:center; }}
  .hero-title {{ font:700 26px var(--sans); margin:6px 0 8px; color:var(--ink); letter-spacing:-.01em; }}
  .badge-live {{ display:inline-flex; align-items:center; gap:5px; padding:3px 8px; border-radius:var(--r-sm); background:var(--live-soft); border:1px solid rgba(155,209,107,.45); color:var(--live); font:600 10px var(--mono); }}
  .badge-amber {{ display:inline-flex; align-items:center; gap:5px; padding:3px 8px; border-radius:var(--r-sm); background:var(--acc-soft); border:1px solid rgba(245,165,36,.45); color:var(--acc); font:600 10px var(--mono); }}
  .arena-wrap {{ display:none; flex-direction:column; gap:8px; background:var(--ground); border:1px solid var(--acc); border-radius:var(--r); padding:12px; }}
  .arena-wrap.open {{ display:flex; }}
  #arenaCanvas {{ width:100%; max-width:920px; height:360px; background:#050605; border:1px solid var(--line-2); border-radius:var(--r-sm); align-self:center; display:block; }}
  #toast {{ position:fixed; bottom:16px; right:16px; background:var(--surface); border:1px solid var(--acc); color:var(--acc); padding:9px 14px; border-radius:var(--r); display:none; font:500 11px var(--mono); z-index:99; box-shadow:0 8px 24px rgba(0,0,0,.6); }}
  .install-banner {{ border-color:var(--acc); background:var(--surface); }}
  @media (max-width: 900px) {{
    .comms-grid, .hero-game {{ grid-template-columns:1fr; }}
  }}
</style>
</head>
<body>
<aside class="rail">
  <a class="ce-mark" href="/?view=home" data-nav="home" title="ce-os Dark Observatory">ce</a>
  <a class="rail-btn active" data-nav="home" href="/?view=home">OBS</a>
  <a class="rail-btn" data-nav="qwen4" href="/?view=qwen4">QWEN4</a>
  <a class="rail-btn" data-nav="comms" href="/?view=comms">COMMS</a>
  <a class="rail-btn" data-nav="games" href="/?view=games">GAMES</a>
  <a class="rail-btn" data-nav="market" href="/?view=market">MKT</a>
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
        <div class="sub">Installs Dark Observatory desktop, Ed25519 sovereign identity, zero-touch mesh auto-join, ce-gpu-fabric, Qwen 4, ce.comms, and Emberwild.</div>
      </div>
      <div class="actions">
        <button class="primary" id="btnLaunchInstaller" type="button">Launch Disk Installer</button>
        <button id="btnLiveDesktop" type="button">Continue Live</button>
      </div>
    </div>
  </section>

  <!-- VIEW 1: OBSERVATORY HOME (OBS) -->
  <div id="view-home" class="view-section">
    <section class="panel ticks">
      <div class="hdr">
        <span>01 // LOCAL &amp; MESH TELEMETRY + 7 HOT-SWITCHABLE SKINS</span>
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
        <span>02 // 1-CLICK ce-net WORKSPACES</span>
        <span style="color:var(--live);">emergent ce:// cell.registry</span>
      </div>
      <div class="launch-grid">
        <a class="launch-card" href="/?view=qwen4" data-nav="qwen4">
          <div class="kind">ce://llm/qwen4-local · ce://llm/qwen4-api</div>
          <h3>Qwen 4 AI Chat <span class="badge-live">EMERGENT</span></h3>
          <div class="summary">Resolves ce://llm/qwen4-local and ce://llm/qwen4-api directly via cell.registry with zero hardcoded ports and full multi-turn history.</div>
        </a>
        <a class="launch-card" href="/?view=comms" data-nav="comms">
          <div class="kind">ce://comms/hub · POST /ce/call</div>
          <h3>ce.comms <span class="badge-live">coms.ce-net.com</span></h3>
          <div class="summary">Connects directly to the real ce.comms hub (emergent ce://comms/hub or https://coms.ce-net.com) via canonical POST /ce/call RPC.</div>
        </a>
        <a class="launch-card" href="/?view=games" data-nav="games">
          <div class="kind">ce://games · MESA / VULKAN</div>
          <h3>Emberwild &amp; Games <span class="badge-amber">PLAY + MOD</span></h3>
          <div class="summary">Launch Emberwild, Emberwild Kingdoms, Spacegame &amp; Grid-Game with GPU offload, mod in VS Code, or jump into the instant offline arena.</div>
        </a>
        <a class="launch-card" href="/?view=market" data-nav="market">
          <div class="kind">ce://market · CAPABILITIES</div>
          <h3>ce://market Hub <span class="badge-amber" id="homeCatalogCount">10 APPS</span></h3>
          <div class="summary">Discover and 1-click install .cell apps, OS skins, and community capabilities with open GitHub sources.</div>
        </a>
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

  <!-- VIEW 2: QWEN 4 LOCAL + API CHAT STUDIO -->
  <div id="view-qwen4" class="view-section">
    <section class="panel ticks qwen-shell">
      <div class="hdr">
        <span>AI // QWEN 4 CHAT — ce://llm/qwen4-local &amp; ce://llm/qwen4-api</span>
        <div class="qwen-toolbar">
          <div class="seg-group" id="qwenModeGroup">
            <button type="button" class="seg active" data-qmode="auto">Auto</button>
            <button type="button" class="seg" data-qmode="local">Local</button>
            <button type="button" class="seg" data-qmode="api">API</button>
          </div>
          <span class="badge-live" id="qwenBackendBadge">DISCOVERING ce://...</span>
          <button type="button" id="btnQwenConfig">Connection Config</button>
          <button type="button" id="btnQwenClear">New Chat</button>
        </div>
      </div>

      <div id="qwenConfigDrawer" class="config-drawer">
        <div class="k" style="color:var(--acc);">EMERGENT ce://llm/qwen4 DISCOVERY &amp; OVERRIDE SETTINGS (SAVED 0600 LOCALLY)</div>
        <div class="sub" id="qwenDiscoverySummary">Scanning cell.registry for ce://llm/qwen4-local and ce://llm/qwen4-api...</div>
        <div class="form-row">
          <div>
            <div class="sub" style="margin-bottom:4px;">Local Override (optional — leave blank for ce://llm/qwen4-local)</div>
            <input id="cfgLocalEndpoint" placeholder="Discovered automatically via cell.registry" />
          </div>
          <div>
            <div class="sub" style="margin-bottom:4px;">Local Model ID</div>
            <input id="cfgLocalModel" placeholder="qwen4-local" />
          </div>
          <div>
            <div class="sub" style="margin-bottom:4px;">API Gateway URL (optional — leave blank for ce://llm/qwen4-api)</div>
            <input id="cfgApiBase" placeholder="Discovered via ce://llm/qwen4-api or https://..." />
          </div>
          <div>
            <div class="sub" style="margin-bottom:4px;">API Model ID</div>
            <input id="cfgApiModel" placeholder="qwen/qwen4-35b-a3b" />
          </div>
          <div>
            <div class="sub" style="margin-bottom:4px;">ce-cap / API Key <span id="cfgKeyHint" style="color:var(--live);"></span></div>
            <input id="cfgApiKey" type="password" placeholder="ce-cap or sk-... (blank keeps existing)" />
          </div>
        </div>
        <div class="actions" style="margin-top:4px;">
          <button type="button" class="primary" id="btnSaveQwenCfg">Save Settings</button>
          <button type="button" id="btnCloseQwenCfg">Close</button>
        </div>
      </div>

      <div id="qwenLog" class="qwen-log">
        <div class="msg-bubble ai">
          <div class="msg-head"><span>QWEN 4 // ce-net AI</span><span>ce://llm/qwen4-local + ce://llm/qwen4-api</span></div>
          <div>Welcome to Qwen 4 on ce-os. Requests automatically discover ce://llm/qwen4-local and ce://llm/qwen4-api via cell.registry with zero hardcoded ports. Ask anything — coding, homework, modding Emberwild, or building a .cell app.</div>
        </div>
      </div>

      <div class="chip-row" id="qwenChips">
        <button type="button" class="prompt-chip" data-prompt="Help me design a custom quest and boss fight mod for Emberwild.">Mod an Emberwild quest</button>
        <button type="button" class="prompt-chip" data-prompt="Write a clean Rust starter cell for ce-net that reports solar battery status.">Build a ce-net .cell app</button>
        <button type="button" class="prompt-chip" data-prompt="Explain how Vulkan GPU acceleration works in simple terms.">Explain Vulkan GPU accel</button>
        <button type="button" class="prompt-chip" data-prompt="Help me plan a Python game project for school.">Python school game plan</button>
      </div>

      <form id="qwenForm" style="display:flex;gap:8px;">
        <input id="qwenInput" placeholder="Ask Qwen 4 anything (ce://llm/qwen4-local or ce://llm/qwen4-api)..." required autocomplete="off" />
        <button class="primary" type="submit" id="qwenSendBtn">Send</button>
      </form>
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
        <div class="k" style="color:var(--acc);">ce.comms CAPABILITY AUTH (0600 LOCAL STORAGE · NEVER SENT TO THIRD PARTIES)</div>
        <div class="form-row">
          <div>
            <div class="sub" style="margin-bottom:4px;">ce://comms/hub Override (leave blank for emergent cell.registry / coms.ce-net.com)</div>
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

  <!-- VIEW 5: CE://MARKET CATALOG -->
  <div id="view-market" class="view-section">
    <section class="panel ticks">
      <div class="hdr">
        <span>ce://market — INSTALLED APPS, CAPABILITIES &amp; OPEN SOURCES</span>
        <input id="search" placeholder="Filter ce:// apps, capabilities, skins..." style="width:340px;max-width:100%;" />
      </div>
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
let allItems = [];
let activeSkin = 'foreman-observatory';
let qwenMode = 'auto';
let qwenHistory = [];

// Typed same-origin hub client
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
  window.__toastTimer = setTimeout(() => toast.style.display = 'none', 3400);
}}

function esc(s) {{
  return String(s || '').replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;').replace(/"/g,'&quot;');
}}

const VIEW_LABELS = {{
  home: 'observatory.',
  qwen4: 'qwen 4 ai.',
  comms: 'ce.comms.',
  games: 'emberwild.',
  market: 'ce://market.'
}};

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
  if (updateUrl) {{
    history.replaceState(null, '', '/?view=' + encodeURIComponent(view));
  }}
  if (view === 'qwen4') loadQwenStatus();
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

/* ── Qwen 4 Emergent ce://llm/qwen4-local & ce://llm/qwen4-api ───────────── */
async function loadQwenStatus() {{
  try {{
    const [, st] = await CeHub.get('/api/qwen4/status');
    qwenMode = st.mode || 'auto';
    document.querySelectorAll('#qwenModeGroup [data-qmode]').forEach(b => {{
      b.classList.toggle('active', b.getAttribute('data-qmode') === qwenMode);
    }});
    const badge = document.getElementById('qwenBackendBadge');
    if (st.local_ready && st.api_ready) {{
      badge.textContent = 'ce://llm/qwen4-local + qwen4-api';
    }} else if (st.local_ready) {{
      badge.textContent = 'ce://llm/qwen4-local READY';
    }} else if (st.api_ready) {{
      badge.textContent = 'ce://llm/qwen4-api READY';
    }} else {{
      badge.textContent = 'AWAITING ce://llm/qwen4';
    }}
    document.getElementById('qwenDiscoverySummary').textContent =
      'Local: ' + (st.local_endpoint || 'none') + ' (' + (st.local_source || '') + ')  |  API: ' + (st.api_base_url || 'none') + ' (' + (st.api_source || '') + ')';
    document.getElementById('cfgLocalEndpoint').value = st.local_endpoint || '';
    document.getElementById('cfgLocalModel').value = st.local_model || '';
    document.getElementById('cfgApiBase').value = st.api_base_url || '';
    document.getElementById('cfgApiModel').value = st.api_model || '';
    document.getElementById('cfgKeyHint').textContent = st.api_configured ? ('(saved: ' + (st.api_key_masked || 'cell.registry') + ')') : '(not set)';
  }} catch (e) {{}}
}}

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
    local_model: document.getElementById('cfgLocalModel').value.trim(),
    api_base_url: document.getElementById('cfgApiBase').value.trim(),
    api_model: document.getElementById('cfgApiModel').value.trim(),
    api_key: document.getElementById('cfgApiKey').value.trim()
  }};
  const [st] = await CeHub.post('/api/qwen4/config', payload);
  if (st < 300) {{
    document.getElementById('cfgApiKey').value = '';
    cfgDrawer.classList.remove('open');
    notify('Saved Qwen 4 connection settings');
    loadQwenStatus();
  }} else {{
    notify('Could not save settings');
  }}
}});

document.getElementById('btnQwenClear').addEventListener('click', () => {{
  qwenHistory = [];
  document.getElementById('qwenLog').innerHTML = `
    <div class="msg-bubble ai">
      <div class="msg-head"><span>QWEN 4 // ce-net AI</span><span>NEW CONVERSATION</span></div>
      <div>Conversation cleared. Ask Qwen 4 anything!</div>
    </div>`;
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
  log.insertAdjacentHTML('beforeend', `<div class="msg-bubble user"><div class="msg-head"><span>YOU</span><span>${{esc(qwenMode)}}</span></div><div>${{esc(prompt)}}</div></div>`);
  qwenHistory.push({{ role: 'user', content: prompt }});
  inp.value = '';
  btn.disabled = true;
  btn.textContent = 'Thinking...';
  log.scrollTop = log.scrollHeight;
  try {{
    const [, d] = await CeHub.post('/api/qwen4/chat', {{ prompt, mode: qwenMode, messages: qwenHistory.slice(-10) }});
    const reply = d.reply || d.error || 'No response';
    qwenHistory.push({{ role: 'assistant', content: reply }});
    log.insertAdjacentHTML('beforeend', `<div class="msg-bubble ai"><div class="msg-head"><span>QWEN 4 (${{esc(d.backend || 'ce-net')}})</span><span>${{d.latency_ms || 0}} ms</span></div><div>${{esc(reply)}}</div></div>`);
    log.scrollTop = log.scrollHeight;
  }} catch (err) {{
    notify('Qwen 4 request failed');
  }} finally {{
    btn.disabled = false;
    btn.textContent = 'Send';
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
    if (game === 'emberwild' && d.launched === false) {{
      startArena();
    }}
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
function renderMarket() {{
  const q = (search.value || '').toLowerCase();
  const filtered = allItems.filter(i =>
    (i.name + ' ' + i.capability + ' ' + i.summary + ' ' + i.kind + ' ' + (i.tags || []).join(' ')).toLowerCase().includes(q)
  );
  const cnt = document.getElementById('homeCatalogCount');
  if (cnt) cnt.textContent = allItems.length + ' APPS';
  grid.innerHTML = filtered.map(i => `
    <article class="card">
      <div class="kind">${{esc(i.kind)}} · ${{esc(i.capability)}} · ${{esc(i.cell_uri)}}</div>
      <h3>${{esc(i.name)}}</h3>
      <div class="summary">${{esc(i.summary)}}</div>
      <div class="meta"><span>By ${{esc(i.author)}}</span><span>${{esc((i.tags||[]).join(', '))}}</span></div>
      <div class="actions">
        <button class="primary" type="button" data-install="${{esc(i.id)}}">Install .cell</button>
        <a class="btn" href="${{esc(i.github_url)}}" target="_blank" rel="noopener">Source ↗</a>
      </div>
    </article>
  `).join('');
  grid.querySelectorAll('[data-install]').forEach(btn => {{
    btn.addEventListener('click', () => installItem(btn.getAttribute('data-install')));
  }});
}}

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

fn status_line(code: u16) -> &'static str {
    match code {
        200 => "200 OK",
        201 => "201 Created",
        204 => "204 No Content",
        400 => "400 Bad Request",
        401 => "401 Unauthorized",
        403 => "403 Forbidden",
        404 => "404 Not Found",
        429 => "429 Too Many Requests",
        502 => "502 Bad Gateway",
        _ => "500 Internal Server Error",
    }
}

fn handle_client(stream: TcpStream, store: Arc<MarketStore>, port: u16) {
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0];
    let raw_target = parts[1];
    let path = raw_target.split('?').next().unwrap_or("/");

    let mut content_len: usize = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0).min(1_048_576);
            }
        }
    }

    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        let _ = reader.read_exact(&mut body);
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
                "capabilities": ["market.catalog", "ui.market", "ui.home", "games.launcher"],
                "ephemeral_port": port,
                "node_id": store.node_id,
                "items": store.list().len(),
            });
            write_http(stream, "200 OK", "application/json", v.to_string().as_bytes());
        }
        ("GET", "/api/registry") => {
            let json = serde_json::to_string_pretty(&store.list_registry()).unwrap_or_else(|_| "[]".into());
            write_http(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("GET", "/api/catalog") => {
            let json = serde_json::to_string_pretty(&store.list()).unwrap_or_else(|_| "[]".into());
            write_http(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("GET", "/api/specs") => {
            let json = serde_json::to_string_pretty(&probe_live_specs()).unwrap_or_else(|_| "{}".into());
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
                    let err = serde_json::json!({"error": e}).to_string();
                    write_http(stream, "400 Bad Request", "application/json", err.as_bytes());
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
            let (backend, reply, latency_ms) = execute_qwen4_chat(&store, port, &prompt, &history, mode);
            let resp = serde_json::json!({
                "ok": true,
                "backend": backend,
                "reply": reply,
                "latency_ms": latency_ms
            })
            .to_string();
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
                    let err = serde_json::json!({"error": e}).to_string();
                    write_http(stream, "400 Bad Request", "application/json", err.as_bytes());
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
    let mut bind_addr = "0.0.0.0:0".to_string(); // Ephemeral port — zero hardcoded endpoints!
    let mut data_dir = PathBuf::from("/var/lib/ce-os/market");
    let mut registry_dir = PathBuf::from("/run/ce-os/cell-registry");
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
            "--resolve" => {
                i += 1;
                if let Some(v) = args.get(i) { resolve_cap = Some(v.clone()); }
            }
            "--print-catalog" => {
                let store = MarketStore::open(data_dir, registry_dir);
                println!("{}", serde_json::to_string_pretty(&store.list()).unwrap());
                return;
            }
            "-h" | "--help" => {
                println!(
                    "ce-market 0.3.0 — Zero-Hardcoded-Endpoint ce-net Hub, Qwen 4 (ce://llm/qwen4-*), ce.comms (ce://comms/hub) & Emberwild\n\
                     USAGE:\n\
                       ce-market [--bind 0.0.0.0:0] [--data-dir /var/lib/ce-os/market] [--registry-dir /run/ce-os/cell-registry]\n\
                       ce-market --resolve <capability-or-ce-uri> [--registry-dir /run/ce-os/cell-registry]\n\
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

    let store = Arc::new(MarketStore::open(data_dir, registry_dir));
    let listener = TcpListener::bind(&bind_addr)
        .unwrap_or_else(|e| panic!("[ce-market] failed to bind {bind_addr}: {e}"));
    let actual_port = listener.local_addr().unwrap().port();
    store.announce_capabilities(actual_port);
    println!(
        "[ce-market] Announced capabilities [market.catalog, ui.market, ui.home, games.launcher] on ephemeral port {actual_port} (registry={})",
        store.registry_dir.display()
    );

    for incoming in listener.incoming().flatten() {
        let st = Arc::clone(&store);
        thread::spawn(move || handle_client(incoming, st, actual_port));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpStream;

    #[test]
    fn emergent_ce_discovery_qwen4_and_real_comms_rpc_work_without_hardcoded_ports() {
        let base = env::temp_dir().join(format!("ce-market-p3-test-{}", now_unix()));
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("data");
        let reg_dir = base.join("registry");
        fs::create_dir_all(&reg_dir).unwrap();
        #[cfg(unix)]
        {
            let _ = fs::set_permissions(&reg_dir, fs::Permissions::from_mode(0o700));
        }

        // Mock emergent ce.comms cell (POST /ce/call) + mock ce://llm/qwen4-local cell on OS ephemeral ports
        let comms_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let comms_port = comms_listener.local_addr().unwrap().port();
        thread::spawn(move || {
            if let Ok((mut s, _)) = comms_listener.accept() {
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                assert!(req.contains("POST /ce/call"));
                assert!(req.contains("ce://comms/contacts"));
                let resp = r#"{"ok":true,"cap":"ce://comms/contacts","contacts":[{"handle":"leif"}]}"#;
                write_http(s, "200 OK", "application/json", resp.as_bytes());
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

        let qwen_reg = reg_dir.join("qwen4-local.cell.json");
        fs::write(
            &qwen_reg,
            serde_json::json!({
                "schema": "ce-cell-registry/v1",
                "ce_uri": "ce://llm/qwen4-local",
                "endpoint": "https://qwen-local.example.invalid",
                "capabilities": ["ce://llm/qwen4-local"]
            })
            .to_string(),
        )
        .unwrap();
        #[cfg(unix)]
        let _ = fs::set_permissions(&qwen_reg, fs::Permissions::from_mode(0o600));

        let store = MarketStore::open(data_dir, reg_dir.clone());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        store.announce_capabilities(port);

        // Verify ce-market did NOT overwrite ce.comms.cell.json!
        let comms_status = probe_comms_status(&store, port);
        assert_eq!(comms_status["hub_url"], format!("http://127.0.0.1:{comms_port}"));
        assert_eq!(comms_status["rpc_url"], format!("http://127.0.0.1:{comms_port}/ce/call"));

        // Verify real POST /ce/call forwarding to ce.comms
        let (code, rpc_resp) = forward_comms_ce_call(
            &store,
            port,
            &serde_json::json!({"cap": "cell://comms/contacts"}),
        );
        assert_eq!(code, 200);
        assert_eq!(rpc_resp["ok"], true);
        assert_eq!(rpc_resp["cap"], "ce://comms/contacts");

        // Verify emergent ce://llm/qwen4-local discovery
        let qst = probe_qwen4_status(&store, port);
        assert_eq!(qst["local_ready"], true);
        assert_eq!(qst["local_endpoint"], "https://qwen-local.example.invalid");

        // Verify catalog & API endpoint
        let st_arc = Arc::new(store);
        let st_bg = Arc::clone(&st_arc);
        thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                handle_client(stream, st_bg, port);
            }
        });
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        client.write_all(b"GET /api/catalog HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        let mut resp = String::new();
        client.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK"));
        assert!(resp.contains("ce://comms/hub"));
        assert!(resp.contains("ce://llm/qwen4-api"));

        let _ = fs::remove_dir_all(&base);
    }
}
