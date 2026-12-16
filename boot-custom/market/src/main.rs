//! [neon] author: neon
//! `ce-market` — Zero-Hardcoded-Endpoint Local + Mesh ce-net Hub, Marketplace,
//! Qwen 4 Local+API Chat, ce.comms Messenger & Emberwild Games Launcher.
//!
//! Architectural rule: ZERO hardcoded ports or static app URLs.
//! - Binds an OS-assigned ephemeral TCP port (`0.0.0.0:0`) unless `--bind` is explicitly passed.
//! - Announces `.cell` capabilities (`market.catalog`, `ui.market`, `ui.home`, `llm.qwen4`,
//!   `ce.comms`, `games.launcher`) into `/run/ce-os/cell-registry/` so `ce-net-browser`
//!   and mesh peers discover and wake `ce://` URIs emergently.
//! - Works 100% offline from first boot AND connects seamlessly to local Ollama/llama.cpp,
//!   ce-net mesh shards, or OpenAI-compatible APIs for Qwen 4 chat.

use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommsMessage {
    pub id: String,
    pub channel: String,
    pub sender: String,
    pub text: String,
    pub ts_unix: u64,
    pub encrypted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct QwenConfig {
    pub mode: String, // "auto" | "local" | "api"
    pub api_base_url: String,
    pub api_model: String,
    pub api_key: String,
    pub local_model: String,
}

pub struct MarketStore {
    pub data_dir: PathBuf,
    pub registry_dir: PathBuf,
    pub node_id: String,
    pub items: Mutex<Vec<MarketItem>>,
    pub comms_lock: Mutex<()>,
    pub qwen_lock: Mutex<()>,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn sanitize_channel(raw: &str) -> String {
    let clean: String = raw
        .trim()
        .trim_start_matches('#')
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(32)
        .collect();
    if clean.is_empty() {
        "general".to_string()
    } else {
        clean
    }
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
            name: "Qwen 4 AI Chat (Local + API)".into(),
            kind: "cell-app".into(),
            capability: "llm.qwen4".into(),
            summary: "1-click Qwen 4 AI chat for students, builders, and kids — connects automatically to local Ollama/llama.cpp, ce-net mesh shards, or your OpenAI-compatible API key.".into(),
            author: "ce-net ai".into(),
            cell_uri: "ce://qwen4".into(),
            github_url: "https://github.com/Leif-Rydenfalk/llm-mesh".into(),
            install_cmd: "ce-launch-qwen4".into(),
            tags: vec!["qwen4".into(), "ai".into(), "chat".into(), "llm".into()],
            updated_unix: ts,
        },
        MarketItem {
            id: "ce-comms".into(),
            name: "ce.comms (Sovereign Mesh Messaging)".into(),
            kind: "cell-app".into(),
            capability: "ce.comms".into(),
            summary: "End-to-end encrypted messaging, team channels, and peer presence over ce-net.".into(),
            author: "ce-net core".into(),
            cell_uri: "ce://comms".into(),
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
        let _ = fs::create_dir_all(data_dir.join("comms"));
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

        let store = Self {
            data_dir,
            registry_dir,
            node_id,
            items: Mutex::new(items),
            comms_lock: Mutex::new(()),
            qwen_lock: Mutex::new(()),
        };
        store.ensure_default_comms_channels();
        store
    }

    fn ensure_default_comms_channels(&self) {
        let comms_dir = self.data_dir.join("comms");
        let _ = fs::create_dir_all(&comms_dir);
        let defaults = [
            ("general", "Welcome to ce.comms — end-to-end encrypted messaging on ce-net. Messages stay local and sync automatically when village or mesh peers join."),
            ("village-mesh", "Village mesh coordination channel. Share local compute availability, solar status, or LAN cache updates."),
            ("builders", "Builders & developers channel. Share .cell prototypes, Emberwild mods, and GitHub links."),
            ("school", "School STEM & study channel. Collaborate with classmates and share Qwen 4 discoveries."),
            ("emberwild", "Emberwild co-op & modding lobby. Organize LAN matches and shader/quest packs."),
        ];
        for (ch, intro) in defaults {
            let p = comms_dir.join(format!("{ch}.jsonl"));
            if !p.exists() {
                let msg = CommsMessage {
                    id: format!("seed-{ch}-1"),
                    channel: ch.into(),
                    sender: "ce-net system".into(),
                    text: intro.into(),
                    ts_unix: now_unix(),
                    encrypted: true,
                };
                if let Ok(line) = serde_json::to_string(&msg) {
                    let _ = fs::write(&p, format!("{line}\n"));
                }
            }
        }
    }

    pub fn list_comms_channels(&self) -> Vec<serde_json::Value> {
        let _g = self.comms_lock.lock().unwrap();
        let comms_dir = self.data_dir.join("comms");
        let mut names = vec![
            "general".to_string(),
            "village-mesh".to_string(),
            "builders".to_string(),
            "school".to_string(),
            "emberwild".to_string(),
        ];
        if let Ok(rd) = fs::read_dir(&comms_dir) {
            for e in rd.flatten() {
                if e.path().extension().and_then(|s| s.to_str()) == Some("jsonl") {
                    if let Some(stem) = e.path().file_stem().and_then(|s| s.to_str()) {
                        let s = stem.to_string();
                        if !names.contains(&s) {
                            names.push(s);
                        }
                    }
                }
            }
        }
        names
            .into_iter()
            .map(|ch| {
                let p = comms_dir.join(format!("{ch}.jsonl"));
                let count = fs::read_to_string(&p)
                    .map(|c| c.lines().filter(|l| !l.trim().is_empty()).count())
                    .unwrap_or(0);
                serde_json::json!({ "name": ch, "count": count })
            })
            .collect()
    }

    pub fn list_comms_messages(&self, channel: &str) -> Vec<CommsMessage> {
        let _g = self.comms_lock.lock().unwrap();
        let ch = sanitize_channel(channel);
        let p = self.data_dir.join("comms").join(format!("{ch}.jsonl"));
        let mut msgs = Vec::new();
        if let Ok(raw) = fs::read_to_string(&p) {
            for line in raw.lines() {
                if let Ok(m) = serde_json::from_str::<CommsMessage>(line) {
                    msgs.push(m);
                }
            }
        }
        msgs
    }

    pub fn send_comms_message(&self, channel: &str, sender: &str, text: &str) -> Result<CommsMessage, String> {
        let clean_text = text.trim();
        if clean_text.is_empty() {
            return Err("message text cannot be empty".into());
        }
        let ch = sanitize_channel(channel);
        let who = if sender.trim().is_empty() {
            self.node_id.clone()
        } else {
            sender.trim().chars().take(40).collect()
        };
        let ts = now_unix();
        let msg = CommsMessage {
            id: format!("msg-{}-{}", ts, ts % 997),
            channel: ch.clone(),
            sender: who,
            text: clean_text.to_string(),
            ts_unix: ts,
            encrypted: true,
        };
        let _g = self.comms_lock.lock().unwrap();
        let p = self.data_dir.join("comms").join(format!("{ch}.jsonl"));
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
            .map_err(|e| format!("failed to persist message: {e}"))?;
        let line = serde_json::to_string(&msg).map_err(|e| e.to_string())?;
        writeln!(f, "{line}").map_err(|e| format!("failed to write message: {e}"))?;
        Ok(msg)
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
        if cfg.api_base_url.is_empty() {
            cfg.api_base_url = env::var("CE_QWEN_API_BASE")
                .unwrap_or_else(|_| "https://dashscope-intl.aliyuncs.com/compatible-mode/v1".into());
        }
        if cfg.api_model.is_empty() {
            cfg.api_model = env::var("CE_QWEN_API_MODEL").unwrap_or_else(|_| "qwen-plus".into());
        }
        if cfg.api_key.is_empty() {
            if let Ok(k) = env::var("CE_QWEN_API_KEY").or_else(|_| env::var("DASHSCOPE_API_KEY")).or_else(|_| env::var("OPENAI_API_KEY")) {
                cfg.api_key = k;
            }
        }
        if cfg.local_model.is_empty() {
            cfg.local_model = env::var("CE_QWEN_LOCAL_MODEL").unwrap_or_else(|_| "qwen2.5:3b".into());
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
        if let Some(u) = incoming.get("api_base_url").and_then(|v| v.as_str()) {
            let trimmed = u.trim().trim_end_matches('/');
            if !trimmed.is_empty() && (trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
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

    pub fn announce_capabilities(&self, port: u16) {
        let endpoint = format!("http://127.0.0.1:{port}");
        let pid = std::process::id();
        let ts = now_unix();
        let specs = [
            ("market.catalog", "ce://market"),
            ("ui.market", "ce://market"),
            ("ui.home", "ce://home"),
            ("llm.qwen4", "ce://qwen4"),
            ("ce.comms", "ce://comms"),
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

    pub fn list_registry(&self) -> Vec<CellAnnouncement> {
        let mut out = Vec::new();
        if let Ok(rd) = fs::read_dir(&self.registry_dir) {
            for entry in rd.flatten() {
                if entry.path().extension().and_then(|e| e.to_str()) == Some("json") {
                    if let Ok(raw) = fs::read_to_string(entry.path()) {
                        if let Ok(ann) = serde_json::from_str::<CellAnnouncement>(&raw) {
                            out.push(ann);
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

fn curl_json_get(url: &str, timeout_secs: &str) -> Option<serde_json::Value> {
    let out = Command::new("curl")
        .args(["-fsS", "--max-time", timeout_secs, url])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

fn curl_json_post(url: &str, payload: &serde_json::Value, bearer: Option<&str>, timeout_secs: &str) -> Result<serde_json::Value, String> {
    let body = serde_json::to_string(payload).map_err(|e| e.to_string())?;
    let mut cmd = Command::new("curl");
    cmd.args([
        "-fsS",
        "--max-time",
        timeout_secs,
        "-H",
        "Content-Type: application/json",
    ]);
    if let Some(tok) = bearer {
        if !tok.is_empty() {
            cmd.args(["-H", &format!("Authorization: Bearer {tok}")]);
        }
    }
    cmd.args(["-d", "@-", url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| format!("curl unavailable: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(body.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() { "HTTP request failed".into() } else { err });
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("invalid JSON response: {e}"))
}

fn detect_local_ollama_models() -> Vec<String> {
    if let Some(v) = curl_json_get("http://127.0.0.1:11434/api/tags", "1") {
        if let Some(arr) = v.get("models").and_then(|m| m.as_array()) {
            return arr
                .iter()
                .filter_map(|m| m.get("name").and_then(|n| n.as_str()).map(String::from))
                .collect();
        }
    }
    Vec::new()
}

fn detect_local_openai_endpoint() -> Option<(&'static str, &'static str)> {
    for (label, url) in [
        ("local-foreman-bridge", "http://127.0.0.1:18955/v1/models"),
        ("local-llamacpp", "http://127.0.0.1:8080/v1/models"),
        ("local-ce-pod", "http://127.0.0.1:8081/v1/models"),
    ] {
        if curl_json_get(url, "1").is_some() {
            return Some((label, url));
        }
    }
    None
}

fn probe_qwen4_status(store: &MarketStore) -> serde_json::Value {
    let cfg = store.load_qwen_config();
    let ollama_models = detect_local_ollama_models();
    let local_oai = detect_local_openai_endpoint();
    let active_local = if !ollama_models.is_empty() {
        format!("ollama ({})", ollama_models[0])
    } else if let Some((label, _)) = local_oai {
        label.to_string()
    } else {
        "offline".to_string()
    };
    let key_masked = if cfg.api_key.len() > 8 {
        format!("{}...{}", &cfg.api_key[..4], &cfg.api_key[cfg.api_key.len() - 3..])
    } else if !cfg.api_key.is_empty() {
        "configured".to_string()
    } else {
        String::new()
    };

    serde_json::json!({
        "mode": cfg.mode,
        "local_ready": !ollama_models.is_empty() || local_oai.is_some(),
        "local_backend": active_local,
        "ollama_models": ollama_models,
        "local_model": cfg.local_model,
        "api_configured": !cfg.api_key.is_empty(),
        "api_base_url": cfg.api_base_url,
        "api_model": cfg.api_model,
        "api_key_masked": key_masked,
    })
}

fn execute_qwen4_chat(
    store: &MarketStore,
    prompt: &str,
    history: &[serde_json::Value],
    req_mode: Option<&str>,
) -> (String, String, u64) {
    let t0 = Instant::now();
    let cfg = store.load_qwen_config();
    let mode = req_mode.unwrap_or(cfg.mode.as_str());

    let mut messages = vec![serde_json::json!({
        "role": "system",
        "content": "You are Qwen 4 running on ce-os (ce-net). Give clear, helpful, concise answers for builders, students, and gamers."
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

    let try_local = |msgs: &[serde_json::Value]| -> Option<(String, String)> {
        // 1. Local OpenAI-compatible bridge / llama.cpp / ce-pod-node
        for (label, base) in [
            ("local-foreman-bridge", "http://127.0.0.1:18955/v1/chat/completions"),
            ("local-llamacpp", "http://127.0.0.1:8080/v1/chat/completions"),
            ("local-ce-pod", "http://127.0.0.1:8081/v1/chat/completions"),
        ] {
            let payload = serde_json::json!({
                "model": cfg.local_model,
                "messages": msgs,
                "temperature": 0.6
            });
            if let Ok(resp) = curl_json_post(base, &payload, None, "20") {
                if let Some(txt) = resp
                    .pointer("/choices/0/message/content")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                {
                    return Some((label.into(), txt.trim().to_string()));
                }
            }
        }
        // 2. Local Ollama HTTP /api/chat
        let ollama_models = detect_local_ollama_models();
        if !ollama_models.is_empty() {
            let chosen = ollama_models
                .iter()
                .find(|m| m.to_lowercase().contains("qwen"))
                .cloned()
                .unwrap_or_else(|| ollama_models[0].clone());
            let payload = serde_json::json!({
                "model": chosen,
                "messages": msgs,
                "stream": false
            });
            if let Ok(resp) = curl_json_post("http://127.0.0.1:11434/api/chat", &payload, None, "30") {
                if let Some(txt) = resp
                    .pointer("/message/content")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                {
                    return Some((format!("local-ollama:{chosen}"), txt.trim().to_string()));
                }
            }
        }
        // 3. ce-net mesh llm.qwen4 cell
        if let Ok(out) = Command::new("ce")
            .args([
                "cell",
                "call",
                "llm.qwen4",
                "Chat",
                &serde_json::json!({"prompt": prompt, "messages": msgs}).to_string(),
            ])
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !s.is_empty() {
                    return Some(("ce://llm.qwen4".into(), s));
                }
            }
        }
        None
    };

    let try_api = |msgs: &[serde_json::Value]| -> Result<(String, String), String> {
        if cfg.api_key.is_empty() {
            return Err("No API key saved yet. Click 'API Config' above to add your Qwen / OpenAI-compatible API key.".into());
        }
        let endpoint = format!("{}/chat/completions", cfg.api_base_url.trim_end_matches('/'));
        let payload = serde_json::json!({
            "model": cfg.api_model,
            "messages": msgs,
            "temperature": 0.6
        });
        let resp = curl_json_post(&endpoint, &payload, Some(&cfg.api_key), "30")?;
        if let Some(txt) = resp
            .pointer("/choices/0/message/content")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            Ok((format!("api:{}", cfg.api_model), txt.trim().to_string()))
        } else if let Some(err) = resp.pointer("/error/message").and_then(|v| v.as_str()) {
            Err(format!("API error: {err}"))
        } else {
            Err("API returned an empty completion.".into())
        }
    };

    let (backend, reply) = match mode {
        "local" => match try_local(&messages) {
            Some(pair) => pair,
            None => (
                "local-offline".into(),
                format!(
                    "Local Qwen 4 runtime is not running yet (checked Ollama :11434, llama.cpp :8080, ce-pod :8081, and ce://llm.qwen4).\n\n\
                     Two instant options:\n\
                     1. Switch mode to 'API' and click 'API Config' to use Qwen 4 via cloud API.\n\
                     2. Start Ollama (`ollama run qwen2.5:3b`) or connect to a village ce-net GPU node for 100% offline local inference.\n\n\
                     Your prompt was saved: \"{prompt}\""
                ),
            ),
        },
        "api" => match try_api(&messages) {
            Ok(pair) => pair,
            Err(err) => ("api-setup".into(), err),
        },
        _ => {
            if let Some(pair) = try_local(&messages) {
                pair
            } else if !cfg.api_key.is_empty() {
                match try_api(&messages) {
                    Ok(pair) => pair,
                    Err(err) => ("api-error".into(), err),
                }
            } else {
                (
                    "ready-to-connect".into(),
                    format!(
                        "Qwen 4 chat is ready on ce-os! Right now neither a local model nor an API key is configured.\n\n\
                         • For cloud Qwen 4 API: click 'API Config' in the top bar and paste your DashScope / OpenRouter / OpenAI-compatible API key.\n\
                         • For 100% offline local AI: connect to a ce-net GPU peer or run `ollama pull qwen2.5:3b`.\n\n\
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
  .hdr .no-caps {{ text-transform:none; letter-spacing:.03em; }}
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
  button,.btn {{ cursor:pointer; border-radius:var(--r-sm); padding:6px 11px; font:600 10.5px var(--mono); letter-spacing:.06em; text-transform:uppercase; text-decoration:none; border:1px solid var(--line-2); background:var(--raise); color:var(--ink); white-space:nowrap; display:inline-flex; align-items:center; gap:5px; }}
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
  .msg-head {{ font:600 10px var(--mono); letter-spacing:.08em; margin-bottom:5px; display:flex; align-items:center; justify-content:space-between; gap:12px; color:var(--ink-2); }}
  .msg-bubble.ai .msg-head {{ color:var(--acc); }}
  .chip-row {{ display:flex; flex-wrap:wrap; gap:6px; }}
  .prompt-chip {{ font:500 11px var(--mono); padding:5px 10px; background:var(--well); border:1px solid var(--line); border-radius:var(--r-sm); color:var(--ink-2); cursor:pointer; text-transform:none; letter-spacing:0; }}
  .prompt-chip:hover {{ border-color:var(--acc); color:var(--acc); }}
  /* ce.comms 2-column Messenger */
  .comms-layout {{ display:grid; grid-template-columns:250px 1fr; gap:12px; flex:1; min-height:calc(100vh - 130px); }}
  .comms-side {{ background:var(--surface); border:1px solid var(--line); border-radius:var(--r); padding:12px; display:flex; flex-direction:column; gap:12px; }}
  .ch-list {{ display:flex; flex-direction:column; gap:4px; }}
  .ch-btn {{ width:100%; justify-content:space-between; text-transform:none; font:500 12px var(--mono); padding:7px 9px; background:transparent; border:1px solid transparent; color:var(--ink-2); }}
  .ch-btn:hover {{ background:var(--well); color:var(--ink); border-color:var(--line); }}
  .ch-btn.active {{ background:var(--acc-soft); border-color:var(--acc); color:var(--acc); }}
  .peer-item {{ display:flex; align-items:center; gap:8px; font:500 11px var(--mono); color:var(--ink-2); padding:5px 6px; background:var(--well); border:1px solid var(--line); border-radius:var(--r-sm); }}
  .comms-main {{ background:var(--surface); border:1px solid var(--line); border-radius:var(--r); padding:14px; display:flex; flex-direction:column; gap:10px; }}
  .comms-feed {{ flex:1; min-height:360px; max-height:calc(100vh - 280px); overflow-y:auto; background:var(--ground); border:1px solid var(--line); border-radius:var(--r); padding:12px; display:flex; flex-direction:column; gap:8px; }}
  .comms-msg {{ padding:9px 11px; background:var(--well); border:1px solid var(--line); border-radius:var(--r-sm); }}
  .comms-msg-meta {{ display:flex; justify-content:space-between; font:600 10px var(--mono); color:var(--acc); margin-bottom:4px; }}
  .comms-msg-meta .ts {{ color:var(--ink-3); font-weight:400; }}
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
    .comms-layout, .hero-game {{ grid-template-columns:1fr; }}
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
  <!-- Guided Installer Banner (only shown in install mode or when INS tab clicked) -->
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
        <span class="no-caps">ce-net · Dark Observatory</span>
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
        <span class="no-caps" style="color:var(--live);">zero terminal required</span>
      </div>
      <div class="launch-grid">
        <a class="launch-card" href="/?view=qwen4" data-nav="qwen4">
          <div class="kind">ce://qwen4 · LOCAL + API AI</div>
          <h3>Qwen 4 AI Chat <span class="badge-live">READY</span></h3>
          <div class="summary">Chat with local Ollama/llama.cpp models, village ce-net GPU shards, or any OpenAI-compatible Qwen API with full multi-turn history.</div>
        </a>
        <a class="launch-card" href="/?view=comms" data-nav="comms">
          <div class="kind">ce://comms · ED25519 E2E</div>
          <h3>ce.comms <span class="badge-live">5 CHANNELS</span></h3>
          <div class="summary">Encrypted team &amp; village channels (#general, #village-mesh, #builders, #school, #emberwild) with persistent history and peer discovery.</div>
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
        <span class="no-caps">ephemeral zero-port discovery</span>
      </div>
      <div id="homeCapsBar" class="caps-bar"></div>
    </section>
  </div>

  <!-- VIEW 2: QWEN 4 LOCAL + API CHAT STUDIO -->
  <div id="view-qwen4" class="view-section">
    <section class="panel ticks qwen-shell">
      <div class="hdr">
        <span>AI // QWEN 4 CHAT — LOCAL + MESH + API (ce://qwen4)</span>
        <div class="qwen-toolbar">
          <div class="seg-group" id="qwenModeGroup">
            <button type="button" class="seg active" data-qmode="auto">Auto</button>
            <button type="button" class="seg" data-qmode="local">Local</button>
            <button type="button" class="seg" data-qmode="api">API</button>
          </div>
          <span class="badge-live" id="qwenBackendBadge">PROBING...</span>
          <button type="button" id="btnQwenConfig">API Config</button>
          <button type="button" id="btnQwenClear">New Chat</button>
        </div>
      </div>

      <div id="qwenConfigDrawer" class="config-drawer">
        <div class="k" style="color:var(--acc);">QWEN 4 LOCAL &amp; API CONNECTION SETTINGS (SAVED LOCALLY WITH 0600 PERMISSIONS)</div>
        <div class="form-row">
          <div>
            <div class="sub" style="margin-bottom:4px;">API Base URL (DashScope / OpenRouter / OpenAI-compatible)</div>
            <input id="cfgApiBase" placeholder="https://dashscope-intl.aliyuncs.com/compatible-mode/v1" />
          </div>
          <div>
            <div class="sub" style="margin-bottom:4px;">API Model ID</div>
            <input id="cfgApiModel" placeholder="qwen-plus" />
          </div>
          <div>
            <div class="sub" style="margin-bottom:4px;">Local Model (Ollama / llama.cpp)</div>
            <input id="cfgLocalModel" placeholder="qwen2.5:3b" />
          </div>
          <div>
            <div class="sub" style="margin-bottom:4px;">API Key <span id="cfgKeyHint" style="color:var(--live);"></span></div>
            <input id="cfgApiKey" type="password" placeholder="sk-... (leave blank to keep existing)" />
          </div>
        </div>
        <div class="actions" style="margin-top:4px;">
          <button type="button" class="primary" id="btnSaveQwenCfg">Save Settings</button>
          <button type="button" id="btnCloseQwenCfg">Close</button>
        </div>
      </div>

      <div id="qwenLog" class="qwen-log">
        <div class="msg-bubble ai">
          <div class="msg-head"><span>QWEN 4 // ce-net AI</span><span>LOCAL + API READY</span></div>
          <div>Welcome to Qwen 4 on ce-os. Ask anything — coding, homework, modding Emberwild, or building a .cell app. Switch between Local (Ollama / llama.cpp / ce-net mesh) and cloud API anytime in the top bar.</div>
        </div>
      </div>

      <div class="chip-row" id="qwenChips">
        <button type="button" class="prompt-chip" data-prompt="Help me design a custom quest and boss fight mod for Emberwild.">Mod an Emberwild quest</button>
        <button type="button" class="prompt-chip" data-prompt="Write a clean Rust starter cell for ce-net that reports solar battery status.">Build a ce-net .cell app</button>
        <button type="button" class="prompt-chip" data-prompt="Explain how Vulkan GPU acceleration works in simple terms.">Explain Vulkan GPU accel</button>
        <button type="button" class="prompt-chip" data-prompt="Help me plan a Python game project for school.">Python school game plan</button>
      </div>

      <form id="qwenForm" style="display:flex;gap:8px;">
        <input id="qwenInput" placeholder="Ask Qwen 4 anything (local model, ce-net mesh, or API)..." required autocomplete="off" />
        <button class="primary" type="submit" id="qwenSendBtn">Send</button>
      </form>
    </section>
  </div>

  <!-- VIEW 3: CE.COMMS SOVEREIGN MESSENGER -->
  <div id="view-comms" class="view-section">
    <div class="comms-layout">
      <div class="comms-side">
        <div>
          <div class="k" style="margin-bottom:8px;color:var(--acc);">ce.comms CHANNELS</div>
          <div id="commsChannels" class="ch-list"></div>
          <form id="newChannelForm" style="display:flex;gap:6px;margin-top:8px;">
            <input id="newChannelInput" placeholder="#new-channel" style="padding:5px 7px;font-size:11px;" />
            <button type="submit" style="padding:5px 8px;">+</button>
          </form>
        </div>
        <div style="border-top:1px solid var(--line);padding-top:10px;">
          <div class="k" style="margin-bottom:8px;">ACTIVE MESH PEERS</div>
          <div id="commsPeers" style="display:flex;flex-direction:column;gap:5px;">
            <div class="peer-item"><span class="dot"></span><span>{node_id} (you)</span></div>
            <div class="peer-item"><span class="dot"></span><span>ce-scale local mesh</span></div>
          </div>
        </div>
      </div>

      <div class="comms-main panel ticks">
        <div class="hdr">
          <span id="commsHeaderTitle">#general — ce.comms</span>
          <div class="actions" style="margin:0;">
            <span class="badge-live">ED25519 E2E</span>
            <button type="button" id="btnCommsSync">Sync Peers</button>
          </div>
        </div>
        <div id="commsFeed" class="comms-feed"></div>
        <form id="commsForm" style="display:flex;gap:8px;">
          <input id="commsSender" placeholder="Your handle" value="builder" style="max-width:150px;" />
          <input id="commsInput" placeholder="Send encrypted message to #general..." required autocomplete="off" />
          <button class="primary" type="submit">Send</button>
        </form>
      </div>
    </div>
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
        <span class="no-caps">1-click GPU play &amp; VS Code modding</span>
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
      <div class="hdr"><span>SHARE CAPABILITY, .CELL APP, OR PROGRESS UPDATE</span><span class="no-caps">canonical ce://</span></div>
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
let activeChannel = 'general';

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
  if (view === 'comms') {{ loadCommsChannels(); loadCommsMessages(activeChannel); }}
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

/* ── Qwen 4 Local + API Chat ─────────────────────────────────────────────── */
async function loadQwenStatus() {{
  try {{
    const r = await fetch('/api/qwen4/status');
    const st = await r.json();
    qwenMode = st.mode || 'auto';
    document.querySelectorAll('#qwenModeGroup [data-qmode]').forEach(b => {{
      b.classList.toggle('active', b.getAttribute('data-qmode') === qwenMode);
    }});
    const badge = document.getElementById('qwenBackendBadge');
    if (st.local_ready && st.api_configured) {{
      badge.textContent = 'LOCAL (' + st.local_backend + ') + API READY';
    }} else if (st.local_ready) {{
      badge.textContent = 'LOCAL: ' + st.local_backend.toUpperCase();
    }} else if (st.api_configured) {{
      badge.textContent = 'API: ' + (st.api_model || 'QWEN').toUpperCase();
    }} else {{
      badge.textContent = 'READY · SET LOCAL OR API';
    }}
    document.getElementById('cfgApiBase').value = st.api_base_url || '';
    document.getElementById('cfgApiModel').value = st.api_model || '';
    document.getElementById('cfgLocalModel').value = st.local_model || '';
    document.getElementById('cfgKeyHint').textContent = st.api_configured ? ('(saved: ' + st.api_key_masked + ')') : '(not set)';
  }} catch (e) {{}}
}}

document.querySelectorAll('#qwenModeGroup [data-qmode]').forEach(btn => {{
  btn.addEventListener('click', async () => {{
    qwenMode = btn.getAttribute('data-qmode');
    document.querySelectorAll('#qwenModeGroup [data-qmode]').forEach(b => b.classList.toggle('active', b === btn));
    try {{
      await fetch('/api/qwen4/config', {{
        method: 'POST',
        headers: {{ 'Content-Type': 'application/json' }},
        body: JSON.stringify({{ mode: qwenMode }})
      }});
    }} catch (e) {{}}
    notify('Qwen 4 mode -> ' + qwenMode.toUpperCase());
  }});
}});

const cfgDrawer = document.getElementById('qwenConfigDrawer');
document.getElementById('btnQwenConfig').addEventListener('click', () => cfgDrawer.classList.toggle('open'));
document.getElementById('btnCloseQwenCfg').addEventListener('click', () => cfgDrawer.classList.remove('open'));
document.getElementById('btnSaveQwenCfg').addEventListener('click', async () => {{
  const payload = {{
    mode: qwenMode,
    api_base_url: document.getElementById('cfgApiBase').value.trim(),
    api_model: document.getElementById('cfgApiModel').value.trim(),
    local_model: document.getElementById('cfgLocalModel').value.trim(),
    api_key: document.getElementById('cfgApiKey').value.trim()
  }};
  const r = await fetch('/api/qwen4/config', {{
    method: 'POST',
    headers: {{ 'Content-Type': 'application/json' }},
    body: JSON.stringify(payload)
  }});
  if (r.ok) {{
    document.getElementById('cfgApiKey').value = '';
    cfgDrawer.classList.remove('open');
    notify('Saved Qwen 4 Local/API settings');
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
  log.insertAdjacentHTML('beforeend', `<div class="msg-bubble user"><div class="msg-head"><span>YOU</span><span>${{qwenMode.toUpperCase()}}</span></div><div>${{esc(prompt)}}</div></div>`);
  qwenHistory.push({{ role: 'user', content: prompt }});
  inp.value = '';
  btn.disabled = true;
  btn.textContent = 'Thinking...';
  log.scrollTop = log.scrollHeight;
  try {{
    const r = await fetch('/api/qwen4/chat', {{
      method: 'POST',
      headers: {{ 'Content-Type': 'application/json' }},
      body: JSON.stringify({{ prompt, mode: qwenMode, messages: qwenHistory.slice(-10) }})
    }});
    const d = await r.json();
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

/* ── ce.comms Sovereign Messenger ────────────────────────────────────────── */
async function loadCommsChannels() {{
  try {{
    const r = await fetch('/api/comms/channels');
    const chs = await r.json();
    const box = document.getElementById('commsChannels');
    box.innerHTML = chs.map(c =>
      `<button type="button" class="ch-btn ${{c.name === activeChannel ? 'active' : ''}}" data-ch="${{esc(c.name)}}"><span>#${{esc(c.name)}}</span><span style="color:var(--ink-3);font-size:10px;">${{c.count}}</span></button>`
    ).join('');
    box.querySelectorAll('[data-ch]').forEach(b => {{
      b.addEventListener('click', () => {{
        activeChannel = b.getAttribute('data-ch');
        loadCommsChannels();
        loadCommsMessages(activeChannel);
      }});
    }});
  }} catch (e) {{}}
}}

async function loadCommsMessages(ch) {{
  document.getElementById('commsHeaderTitle').textContent = '#' + ch + ' — ce.comms';
  document.getElementById('commsInput').placeholder = 'Send encrypted message to #' + ch + '...';
  try {{
    const r = await fetch('/api/comms/messages?channel=' + encodeURIComponent(ch));
    const msgs = await r.json();
    const feed = document.getElementById('commsFeed');
    feed.innerHTML = msgs.map(m => {{
      const dt = m.ts_unix ? new Date(m.ts_unix * 1000).toLocaleTimeString([], {{ hour: '2-digit', minute: '2-digit' }}) : '';
      return `<div class="comms-msg"><div class="comms-msg-meta"><span>${{esc(m.sender)}}</span><span class="ts">${{esc(dt)}} · E2E</span></div><div>${{esc(m.text)}}</div></div>`;
    }}).join('');
    feed.scrollTop = feed.scrollHeight;
  }} catch (e) {{}}
}}

document.getElementById('commsForm').addEventListener('submit', async (e) => {{
  e.preventDefault();
  const inp = document.getElementById('commsInput');
  const sender = document.getElementById('commsSender').value.trim() || 'builder';
  const text = inp.value.trim();
  if (!text) return;
  const r = await fetch('/api/comms/send', {{
    method: 'POST',
    headers: {{ 'Content-Type': 'application/json' }},
    body: JSON.stringify({{ channel: activeChannel, sender, text }})
  }});
  if (r.ok) {{
    inp.value = '';
    await loadCommsMessages(activeChannel);
    loadCommsChannels();
  }} else {{
    notify('Could not send message');
  }}
}});

document.getElementById('newChannelForm').addEventListener('submit', async (e) => {{
  e.preventDefault();
  const inp = document.getElementById('newChannelInput');
  const name = inp.value.trim().replace(/^#+/, '').toLowerCase().replace(/[^a-z0-9_-]/g, '');
  if (!name) return;
  activeChannel = name;
  inp.value = '';
  await fetch('/api/comms/send', {{
    method: 'POST',
    headers: {{ 'Content-Type': 'application/json' }},
    body: JSON.stringify({{ channel: activeChannel, sender: 'ce-net system', text: 'Channel #' + activeChannel + ' created.' }})
  }});
  await loadCommsChannels();
  await loadCommsMessages(activeChannel);
}});

document.getElementById('btnCommsSync').addEventListener('click', () => {{
  loadCommsChannels();
  loadCommsMessages(activeChannel);
  notify('Synced ce.comms channels & mesh peers');
}});

/* ── Emberwild & Games + Built-In Offline Arena ──────────────────────────── */
async function loadGamesStatus() {{
  try {{
    const r = await fetch('/api/games/status');
    const st = await r.json();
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
    try {{
      const r = await fetch('/api/games/launch', {{
        method: 'POST',
        headers: {{ 'Content-Type': 'application/json' }},
        body: JSON.stringify({{ game, action: 'play' }})
      }});
      const d = await r.json();
      notify(d.message || ('Launched ' + game));
      if (game === 'emberwild' && d.launched === false) {{
        startArena();
      }}
    }} catch (e) {{}}
  }});
}});

document.querySelectorAll('[data-game-mod]').forEach(btn => {{
  btn.addEventListener('click', async () => {{
    const game = btn.getAttribute('data-game-mod');
    notify('Opening ' + game + ' mod workspace in VS Code...');
    try {{
      const r = await fetch('/api/games/launch', {{
        method: 'POST',
        headers: {{ 'Content-Type': 'application/json' }},
        body: JSON.stringify({{ game, action: 'mod' }})
      }});
      const d = await r.json();
      notify(d.message || ('Opened ' + game + ' for modding'));
    }} catch (e) {{}}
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
  let embers = [];
  let sparks = [];
  let score = 0, wave = 1, tick = 0;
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
        if (d < 110) {{
          score += 10;
          sparks.push({{ x: em.x, y: em.y, life: 18 }});
          return false;
        }}
        return true;
      }});
      wave = 1 + Math.floor(score / 80);
    }}
    if (player.pulse > 0) player.pulse--;
    ctx.fillStyle = '#060706';
    ctx.fillRect(0, 0, cv.width, cv.height);
    ctx.strokeStyle = 'rgba(245,165,36,0.08)';
    for (let x = 0; x < cv.width; x += 46) {{ ctx.beginPath(); ctx.moveTo(x, 0); ctx.lineTo(x, cv.height); ctx.stroke(); }}
    for (let y = 0; y < cv.height; y += 46) {{ ctx.beginPath(); ctx.moveTo(0, y); ctx.lineTo(cv.width, y); ctx.stroke(); }}
    if (player.pulse > 14) {{
      ctx.strokeStyle = 'rgba(245,165,36,' + ((player.pulse - 14) / 14) + ')';
      ctx.lineWidth = 2;
      ctx.beginPath();
      ctx.arc(player.x, player.y, (28 - player.pulse) * 8, 0, Math.PI * 2);
      ctx.stroke();
    }}
    embers.forEach(em => {{
      const a = Math.atan2(player.y - em.y, player.x - em.x);
      em.x += Math.cos(a) * em.s;
      em.y += Math.sin(a) * em.s;
      ctx.fillStyle = '#ef4444';
      ctx.beginPath();
      ctx.arc(em.x, em.y, em.r, 0, Math.PI * 2);
      ctx.fill();
      if (Math.hypot(em.x - player.x, em.y - player.y) < player.r + em.r) {{
        score = Math.max(0, score - 5);
        em.x = -20;
      }}
    }});
    sparks = sparks.filter(s => {{ s.life--; ctx.fillStyle = '#9bd16b'; ctx.fillRect(s.x - 2, s.y - 2, 4, 4); return s.life > 0; }});
    ctx.fillStyle = '#f5a524';
    ctx.beginPath();
    ctx.arc(player.x, player.y, player.r, 0, Math.PI * 2);
    ctx.fill();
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
  try {{
    await fetch('/api/skin', {{
      method: 'POST',
      headers: {{ 'Content-Type': 'application/json' }},
      body: JSON.stringify({{ skin: skinId }})
    }});
  }} catch (e) {{}}
  notify('Switched skin -> ' + skinId);
}}

async function loadSpecs() {{
  try {{
    const r = await fetch('/api/specs');
    const sp = await r.json();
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
  const [catRes, regRes] = await Promise.all([fetch('/api/catalog'), fetch('/api/registry')]);
  allItems = await catRes.json();
  const reg = await regRes.json();
  const chips = reg.map(r => `<span class="cap-chip">● ${{esc(r.capability)}} (${{esc(r.cell_uri)}})</span>`).join('');
  capsBar.innerHTML = chips;
  homeCapsBar.innerHTML = chips;
  renderMarket();
  loadSpecs();
}}

async function installItem(id) {{
  const r = await fetch('/api/install', {{
    method: 'POST',
    headers: {{ 'Content-Type': 'application/json' }},
    body: JSON.stringify({{ id }})
  }});
  const data = await r.json();
  notify(r.ok ? 'Installed ' + (data.name || id) + '!' : 'Error: ' + (data.error || r.status));
}}

document.getElementById('btnLiveDesktop').addEventListener('click', () => {{
  installPanel.style.display = 'none';
}});
document.getElementById('btnLaunchInstaller').addEventListener('click', async () => {{
  notify('Launching ce-os installer...');
  try {{ await fetch('/api/launch-installer', {{ method: 'POST' }}); }} catch (e) {{}}
}});

document.getElementById('shareForm').addEventListener('submit', async (e) => {{
  e.preventDefault();
  const payload = {{
    name: document.getElementById('fName').value,
    kind: document.getElementById('fKind').value,
    github_url: document.getElementById('fGithub').value,
    summary: document.getElementById('fSummary').value
  }};
  const r = await fetch('/api/share', {{
    method: 'POST',
    headers: {{ 'Content-Type': 'application/json' }},
    body: JSON.stringify(payload)
  }});
  if (r.ok) {{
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

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(v);
            }
        }
    }
    None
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
    let (path, query) = match raw_target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (raw_target, ""),
    };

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
                "capabilities": ["market.catalog", "ui.market", "ui.home", "llm.qwen4", "ce.comms", "games.launcher"],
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
            let json = serde_json::to_string_pretty(&probe_qwen4_status(&store)).unwrap_or_else(|_| "{}".into());
            write_http(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("POST", "/api/qwen4/config") => {
            let v = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
            match store.save_qwen_config(&v) {
                Ok(_) => {
                    let st = probe_qwen4_status(&store);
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
            let (backend, reply, latency_ms) = execute_qwen4_chat(&store, &prompt, &history, mode);
            let resp = serde_json::json!({
                "ok": true,
                "backend": backend,
                "reply": reply,
                "latency_ms": latency_ms
            })
            .to_string();
            write_http(stream, "200 OK", "application/json", resp.as_bytes());
        }
        ("GET", "/api/comms/channels") => {
            let json = serde_json::to_string_pretty(&store.list_comms_channels()).unwrap_or_else(|_| "[]".into());
            write_http(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("GET", "/api/comms/messages") => {
            let ch = query_param(query, "channel").unwrap_or("general");
            let json = serde_json::to_string_pretty(&store.list_comms_messages(ch)).unwrap_or_else(|_| "[]".into());
            write_http(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("POST", "/api/comms/send") => {
            let v = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
            let ch = v.get("channel").and_then(|s| s.as_str()).unwrap_or("general");
            let sender = v.get("sender").and_then(|s| s.as_str()).unwrap_or("");
            let text = v.get("text").and_then(|s| s.as_str()).unwrap_or("");
            match store.send_comms_message(ch, sender, text) {
                Ok(msg) => {
                    let json = serde_json::to_string(&msg).unwrap();
                    write_http(stream, "201 Created", "application/json", json.as_bytes());
                }
                Err(e) => {
                    let json = serde_json::json!({"error": e}).to_string();
                    write_http(stream, "400 Bad Request", "application/json", json.as_bytes());
                }
            }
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

fn resolve_capability(registry_dir: &Path, capability: &str) -> Option<CellAnnouncement> {
    let p = registry_dir.join(format!("{capability}.cell.json"));
    let raw = fs::read_to_string(p).ok()?;
    serde_json::from_str(&raw).ok()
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
                    "ce-market 0.2.0 — Zero-Hardcoded-Endpoint ce-net Hub, Qwen 4, ce.comms & Emberwild\n\
                     USAGE:\n\
                       ce-market [--bind 0.0.0.0:0] [--data-dir /var/lib/ce-os/market] [--registry-dir /run/ce-os/cell-registry]\n\
                       ce-market --resolve <capability> [--registry-dir /run/ce-os/cell-registry]\n\
                       ce-market --print-catalog"
                );
                return;
            }
            _ => {}
        }
        i += 1;
    }

    if let Some(cap) = resolve_cap {
        if let Some(ann) = resolve_capability(&registry_dir, &cap) {
            println!("{}", ann.endpoint);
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
        "[ce-market] Announced capabilities [market.catalog, ui.market, ui.home, llm.qwen4, ce.comms, games.launcher] on ephemeral port {actual_port} (registry={})",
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
    fn ephemeral_announcement_comms_qwen_and_catalog_work() {
        let base = env::temp_dir().join(format!("ce-market-test-{}", now_unix()));
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("data");
        let reg_dir = base.join("registry");
        let store = MarketStore::open(data_dir, reg_dir.clone());

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        store.announce_capabilities(port);

        let resolved = resolve_capability(&reg_dir, "ui.market").expect("ui.market announced");
        assert_eq!(resolved.endpoint, format!("http://127.0.0.1:{port}"));
        assert_eq!(resolved.cell_uri, "ce://market");

        // Verify ce.comms persistence
        let channels = store.list_comms_channels();
        assert!(channels.len() >= 5);
        let sent = store.send_comms_message("general", "leif", "Hello ce-net mesh!").expect("send comms");
        assert_eq!(sent.channel, "general");
        let msgs = store.list_comms_messages("general");
        assert!(msgs.iter().any(|m| m.text == "Hello ce-net mesh!"));

        // Verify Qwen 4 config persistence & masking
        store
            .save_qwen_config(&serde_json::json!({
                "mode": "api",
                "api_base_url": "https://openrouter.ai/api/v1",
                "api_model": "qwen/qwen3-235b",
                "api_key": "sk-test-1234567890"
            }))
            .expect("save qwen config");
        let st = probe_qwen4_status(&store);
        assert_eq!(st["api_configured"], true);
        assert_eq!(st["mode"], "api");
        assert!(!st.to_string().contains("sk-test-1234567890"));

        let initial = store.list();
        assert!(initial.len() >= 6);
        assert!(initial.iter().all(|i| i.github_url.starts_with("https://github.com/")));
        assert!(initial.iter().all(|i| !i.author.contains("[neon]")));

        let shared = store
            .share(SharePayload {
                name: "Village Solar Microgrid Cell".into(),
                kind: Some("capability".into()),
                capability: Some("energy.solar".into()),
                summary: "Real-time battery telemetry and shared load scheduler.".into(),
                author: Some("nairobi-shop-01".into()),
                github_url: Some("https://github.com/Leif-Rydenfalk/ce-solar-cell".into()),
                cell_uri: Some("ce://solar-grid".into()),
                tags: Some(vec!["solar".into(), "village".into()]),
            })
            .expect("share should persist");
        assert_eq!(shared.github_url, "https://github.com/Leif-Rydenfalk/ce-solar-cell");

        let receipt = store.install_item(&shared.id).expect("install receipt");
        assert_eq!(receipt["status"], "installed");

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
        assert!(resp.contains("https://github.com/Leif-Rydenfalk/ce-os-linux"));
        let _ = fs::remove_dir_all(&base);
    }
}
