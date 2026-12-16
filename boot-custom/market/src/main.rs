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

use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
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
    pub kind: String,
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
    pub sites_dir: PathBuf,
    pub node_id: String,
    pub items: Mutex<Vec<MarketItem>>,
    pub qwen_lock: Mutex<()>,
    pub comms_lock: Mutex<()>,
    pub sites_lock: Mutex<()>,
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

fn detect_lan_ip() -> String {
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("1.1.1.1:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                let ip = addr.ip().to_string();
                if !ip.starts_with("127.") && ip != "0.0.0.0" {
                    return ip;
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
            summary: "1-click install Visual Studio Code / VSCodium to code, edit your ce://site websites, mod Emberwild, and publish .cell apps.".into(),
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
        let sites_dir = default_sites_dir();
        Self::open_with_sites(data_dir, registry_dir, sites_dir)
    }

    pub fn open_with_sites(data_dir: PathBuf, registry_dir: PathBuf, sites_dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&data_dir);
        let _ = fs::create_dir_all(&registry_dir);
        let _ = fs::create_dir_all(&sites_dir);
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
            sites_dir,
            node_id,
            items: Mutex::new(items),
            qwen_lock: Mutex::new(()),
            comms_lock: Mutex::new(()),
            sites_lock: Mutex::new(()),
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
            "node_id": self.node_id,
            "pid": std::process::id(),
            "announced_unix": meta.created_unix,
            "capabilities": [meta.ce_uri, "ce://sites/host"]
        });
        let raw = serde_json::to_string_pretty(&ann).unwrap_or_default();
        let fname = format!("site.{}.cell.json", meta.slug);
        let _ = fs::write(self.registry_dir.join(&fname), &raw);
        if let Ok(home) = env::var("HOME") {
            if !home.trim().is_empty() {
                let user_reg = PathBuf::from(home).join(".local/state/cell-registry");
                if user_reg.is_dir() && is_trusted_registry_path(&user_reg) {
                    let _ = fs::write(user_reg.join(&fname), &raw);
                }
            }
        }
    }

    pub fn list_sites(&self, port: u16) -> Vec<BuiltSiteMeta> {
        let _g = self.sites_lock.lock().unwrap();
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
                });
            meta.live_path = format!("/sites/{slug}/");
            meta.lan_url = format!("http://{lan_ip}:{port}/sites/{slug}/");
            meta.disk_path = index.display().to_string();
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
        self.items.lock().unwrap().clone()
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

    let key_masked = if cfg.api_key.len() > 8 {
        format!("{}...{}", &cfg.api_key[..4], &cfg.api_key[cfg.api_key.len() - 3..])
    } else if !cfg.api_key.is_empty() {
        "configured".to_string()
    } else {
        String::new()
    };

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
    let site_sys = "You are Qwen 4 Website Builder on ce-os (ce-net). Output ONLY a single complete, self-contained, mobile-responsive HTML5 file (`<!doctype html>...</html>`) with inline CSS and zero external CDN links. Make it look crisp, modern, warm, and high-contrast with a clear hero, 3 feature/service cards, a direct M-Pesa/WhatsApp contact section, and a footer citing ce-net (lowercase) and ce://site.";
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

    let _g = store.sites_lock.lock().unwrap();
    let dir = store.sites_dir.join(&slug);
    fs::create_dir_all(&dir).map_err(|e| format!("failed to create site folder: {e}"))?;
    let index_path = dir.join("index.html");
    fs::write(&index_path, html.as_bytes()).map_err(|e| format!("failed to write index.html: {e}"))?;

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
    };
    let meta_path = dir.join("site.json");
    let _ = fs::write(&meta_path, serde_json::to_string_pretty(&meta).unwrap_or_default());
    drop(_g);

    store.register_site_cell(&meta, self_port);
    Ok((meta, t0.elapsed().as_millis() as u64))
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
        <div class="sub">Installs Dark Observatory desktop, Ed25519 sovereign identity, zero-touch mesh auto-join, Qwen 4 + Website Builder, ce.comms, and Emberwild.</div>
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
        <div class="step-num"><span class="step-badge">1</span> STEP 1 · WI-FI &amp; ce-net MESH</div>
        <h3>Check Your Connection</h3>
        <p id="tutNetSummary">Checking Wi-Fi and nearby ce-net laptops...</p>
        <div class="actions">
          <button type="button" class="live-btn" id="btnTutCheckNet">Check Connection</button>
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
  </section>

  <!-- VIEW 1: OBSERVATORY HOME (OBS) -->
  <div id="view-home" class="view-section">
    <section class="panel">
      <div class="hdr">
        <span>01 // 1-CLICK ce-net WORKSPACES</span>
        <span style="color:var(--live);">emergent ce:// cell.registry</span>
      </div>
      <div class="launch-grid">
        <a class="launch-card" href="/?view=qwen4" data-nav="qwen4">
          <div class="kind">ce://llm/qwen4-api · ce://site/*</div>
          <h3>Qwen 4 AI + Website Builder <span class="badge-live">1-CLICK</span></h3>
          <div class="summary">Chat with Qwen 4 AI and generate + host real websites (~/Sites/&lt;slug&gt;) live on ce-net for all 50 laptops.</div>
        </a>
        <a class="launch-card" href="/?view=comms" data-nav="comms">
          <div class="kind">ce://comms/hub · POST /ce/call</div>
          <h3>ce.comms <span class="badge-live">coms.ce-net.com</span></h3>
          <div class="summary">Encrypted team &amp; shop chat, AI coworkers, and M-Pesa payments via real ce.comms (ce://comms/hub).</div>
        </a>
        <a class="launch-card" href="/?view=games" data-nav="games">
          <div class="kind">ce://games · MESA / VULKAN</div>
          <h3>Emberwild &amp; Games <span class="badge-amber">PLAY + MOD</span></h3>
          <div class="summary">Play Emberwild, Emberwild Kingdoms, Spacegame &amp; Grid-Game with GPU offload, mod in VS Code, or play the instant arena.</div>
        </a>
        <a class="launch-card" href="/?view=market" data-nav="market">
          <div class="kind">ce://market · CAPABILITIES</div>
          <h3>ce://market Hub <span class="badge-amber" id="homeCatalogCount">10 APPS</span></h3>
          <div class="summary">Discover and 1-click install .cell apps, OS skins, and community capabilities with open GitHub sources.</div>
        </a>
      </div>
    </section>

    <section class="panel ticks">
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
  // Show the friendly 3-step tutorial right at top of Home & Qwen 4!
  tutorialPanel.style.display = (view === 'home' || view === 'qwen4') ? 'block' : 'none';
  if (updateUrl) {{
    history.replaceState(null, '', '/?view=' + encodeURIComponent(view));
  }}
  if (view === 'home' || view === 'qwen4') {{ loadNetworkStatus(); loadQwenStatus(); }}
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

document.getElementById('btnTutCheckNet').addEventListener('click', async () => {{
  await Promise.all([loadNetworkStatus(), loadQwenStatus(), loadAll()]);
  notify('Connection, ce:// registry, and Qwen 4 refreshed!');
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
    document.getElementById('sitesCountBadge').textContent = '~/Sites · ' + arr.length + ' LIVE';
    const box = document.getElementById('sitesList');
    if (arr.length === 0) {{
      box.innerHTML = `<div class="well"><div class="sub">No websites built yet — click an example above or type one sentence and hit "Build &amp; Host Website"!</div></div>`;
      return;
    }}
    box.innerHTML = arr.map(s => `
      <div class="site-item">
        <div class="site-item-top">
          <h4>${{esc(s.title)}}</h4>
          <span class="badge-live">${{esc(s.ce_uri)}}</span>
        </div>
        <div class="sub">${{esc(s.disk_path)}} · ${{esc(s.generator)}} · LAN: ${{esc(s.lan_url)}}</div>
        <div class="actions">
          <a class="btn primary" href="${{esc(s.live_path)}}" target="_blank" rel="noopener">OPEN LIVE SITE ↗</a>
          <button type="button" data-site-code="${{esc(s.slug)}}">EDIT IN VS CODE</button>
          <button type="button" class="live-btn" data-site-share="${{esc(s.title)}}|${{esc(s.ce_uri)}}|${{esc(s.lan_url)}}">SHARE IN ce.comms</button>
        </div>
      </div>
    `).join('');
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
    let mut bind_addr = "0.0.0.0:0".to_string();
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
                       ce-market [--bind 0.0.0.0:0] [--data-dir <dir>] [--registry-dir <dir>] [--sites-dir <dir>]\n\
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
    println!(
        "[ce-market] Live on ephemeral port {actual_port} (registry={}, sites={})",
        store.registry_dir.display(),
        store.sites_dir.display()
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
            if let Ok((mut s, _)) = comms_listener.accept() {
                let (req_line, body) = read_http_req(&mut s);
                assert!(req_line.contains("POST /ce/call"));
                assert!(body.contains("ce://comms/contacts"));
                write_http(
                    s,
                    "200 OK",
                    "application/json",
                    br#"{"ok":true,"cap":"ce://comms/contacts","contacts":[{"handle":"leif"}]}"#,
                );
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
}
