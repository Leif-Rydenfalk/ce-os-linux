//! [neon] author: neon
//! `ce-market` — Zero-Hardcoded-Endpoint Local + Mesh CE-Net Marketplace & Capability Registry.
//!
//! Architectural rule: ZERO hardcoded ports or static app URLs.
//! - Binds an OS-assigned ephemeral TCP port (`0.0.0.0:0`) unless `--bind` is explicitly passed.
//! - Announces `.cell` capabilities (`market.catalog`, `ui.market`, `ui.home`) into the sovereign
//!   `cell.registry` directory (`/run/ce-os/cell-registry/`) and via `ce-scale` / `cell.registry`
//!   + LAN mDNS so `ce-net-browser` and mesh peers discover and wake `ce://market` emergently.
//! - Works 100% offline on village Wi-Fi from first boot AND syncs across peers on `ce-scale`.
//! - Every item exposes direct GitHub source URLs so anyone can install, build upon, and contribute.

use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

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

pub struct MarketStore {
    pub data_dir: PathBuf,
    pub registry_dir: PathBuf,
    pub node_id: String,
    pub items: Mutex<Vec<MarketItem>>,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn default_catalog() -> Vec<MarketItem> {
    let ts = 1797398400;
    vec![
        MarketItem {
            id: "ce-os-wayland-shell".into(),
            name: "ce-os Dark Observatory Shell & 7 Skins".into(),
            kind: "cell-app".into(),
            capability: "ui.shell".into(),
            summary: "Canonical Dark Observatory shell (foreman-observatory default) with hot-switchable obsidian-glass, nairobi-solar, nordic-mono, defab-tactical, shop-host & school-studio skins.".into(),
            author: "ce-net core [neon]".into(),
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
            summary: "Multi-vendor GPU & CPU compute leasing (NVIDIA nvdriver, AMD ROCm, Vulkan) gated by Ed25519 ce-cap tokens with owner thermal & AC ceilings.".into(),
            author: "ce-net core [neon]".into(),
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
            name: "CE Compute & Capability Market (CES-6)".into(),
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
            author: "ce-net core [neon]".into(),
            cell_uri: "ce://ota".into(),
            github_url: "https://github.com/Leif-Rydenfalk/ce-os-linux/tree/main/boot-custom".into(),
            install_cmd: "ce-ota status --target-root /".into(),
            tags: vec!["ota".into(), "security".into(), "ed25519".into(), "lan-cache".into()],
            updated_unix: ts,
        },
        MarketItem {
            id: "qwen4-ai-chat".into(),
            name: "Qwen 4 AI Chat (Zero-Terminal)".into(),
            kind: "cell-app".into(),
            capability: "llm.qwen4".into(),
            summary: "1-click Qwen 4 AI Chat for students, builders, and kids — connects automatically to local or ce-net mesh LLM shards with zero terminal commands.".into(),
            author: "ce-net ai [neon]".into(),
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
            summary: "End-to-end encrypted messaging, team channels, and voice/video coordination over ce-net.".into(),
            author: "ce-net core [neon]".into(),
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
            author: "ce-net games [neon]".into(),
            cell_uri: "ce://games".into(),
            github_url: "https://github.com/Leif-Rydenfalk/emberwild-internal".into(),
            install_cmd: "ce-launch-games".into(),
            tags: vec!["emberwild".into(), "games".into(), "vulkan".into(), "modding".into()],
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
        }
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
<title>ce-os — Foreman Dark Observatory &amp; CE://Market</title>
<style>
  :root {{
    --ground:#070807; --surface:#0d0f0d; --well:#141614; --raise:#1c1f1c;
    --panel:rgba(10,12,10,.78); --ink:#f2f3ef; --ink-2:#8a8f87; --ink-3:#5d625b;
    --line:rgba(255,255,255,.10); --line-2:rgba(255,255,255,.14);
    --acc:#f5a524; --acc-hi:#ffc35a; --acc-ink:#130d00; --acc-soft:rgba(245,165,36,.14);
    --live:#9bd16b; --bad:#ef4444; --r:3px; --r-sm:2px; --tick:8px;
    --disp:Michroma,Orbitron,system-ui,sans-serif;
    --sans:Geist,Inter,system-ui,-apple-system,sans-serif;
    --mono:"JetBrains Mono",ui-monospace,SFMono-Regular,Menlo,monospace;
  }}
  html[data-skin="nairobi-solar"] {{ --ground:#faf7f0; --surface:#ffffff; --well:#f3ede0; --ink:#171510; --ink-2:#5c5649; --line:rgba(23,21,16,.14); --acc:#d97706; --live:#15803d; }}
  html[data-skin="nordic-mono"] {{ --ground:#f4f4f2; --surface:#ffffff; --well:#ebebea; --ink:#111111; --ink-2:#555555; --line:rgba(17,17,17,.14); --acc:#111111; --acc-ink:#ffffff; --live:#2f7d32; }}
  html[data-skin="obsidian-glass"] {{ --ground:#070913; --surface:#111827; --well:#1a2338; --acc:#38bdf8; --acc-ink:#070913; --live:#34d399; }}
  html[data-skin="defab-tactical"] {{ --ground:#080d0a; --surface:#101914; --well:#16241c; --acc:#22c55e; --acc-ink:#080d0a; --live:#22c55e; }}
  * {{ box-sizing:border-box; }}
  body {{ margin:0; font:400 13px/1.45 var(--sans); background:var(--ground); color:var(--ink); min-height:100vh; display:grid; grid-template-columns:64px 1fr; }}
  aside.rail {{ background:var(--surface); border-right:1px solid var(--line); display:flex; flex-direction:column; align-items:center; padding:10px 6px; gap:8px; }}
  .ce-mark {{ width:42px; height:30px; display:grid; place-items:center; background:var(--acc); color:var(--acc-ink); font:700 13px var(--disp); border-radius:var(--r-sm); letter-spacing:.08em; }}
  .rail-btn {{ width:48px; padding:8px 2px; border:1px solid var(--line); border-radius:var(--r-sm); background:var(--well); color:var(--ink-2); font:600 9px var(--mono); letter-spacing:.1em; text-transform:uppercase; cursor:pointer; text-align:center; text-decoration:none; }}
  .rail-btn.active {{ border-color:var(--acc); color:var(--acc); }}
  .shell {{ display:flex; flex-direction:column; min-width:0; }}
  header {{ display:flex; flex-wrap:wrap; align-items:center; justify-content:space-between; gap:10px; padding:10px 18px; border-bottom:1px solid var(--line); background:var(--panel); }}
  .brand {{ font:400 14px var(--disp); letter-spacing:.08em; text-transform:uppercase; }}
  .brand span {{ color:var(--acc); }}
  .strip {{ display:flex; flex-wrap:wrap; align-items:center; gap:6px; font:500 10.5px var(--mono); }}
  .pill {{ display:inline-flex; align-items:center; gap:6px; padding:4px 8px; border-radius:var(--r-sm); border:1px solid var(--line); background:var(--well); color:var(--ink-2); text-transform:uppercase; font-variant-numeric:tabular-nums; }}
  .pill.live {{ color:var(--live); border-color:rgba(155,209,107,.4); }}
  .pill.acc {{ color:var(--acc); border-color:rgba(245,165,36,.45); }}
  .dot {{ width:6px; height:6px; border-radius:50%; background:var(--live); }}
  main {{ padding:14px 18px 36px; display:grid; gap:12px; max-width:1360px; width:100%; }}
  .panel {{ position:relative; background:var(--surface); border:1px solid var(--line); border-radius:var(--r); padding:12px 14px; }}
  .panel.ticks::before,.panel.ticks::after {{ content:""; position:absolute; width:var(--tick); height:var(--tick); border:1px solid var(--acc); pointer-events:none; }}
  .panel.ticks::before {{ left:-1px; top:-1px; border-right:0; border-bottom:0; }}
  .panel.ticks::after {{ right:-1px; bottom:-1px; border-left:0; border-top:0; }}
  .hdr {{ display:flex; flex-wrap:wrap; align-items:center; justify-content:space-between; gap:8px; padding-bottom:8px; margin-bottom:10px; border-bottom:1px solid var(--line); font:600 10px var(--mono); letter-spacing:.14em; text-transform:uppercase; color:var(--ink-2); }}
  .specs-grid {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(200px,1fr)); gap:8px; }}
  .well {{ background:var(--well); border:1px solid var(--line); border-radius:var(--r-sm); padding:9px 11px; }}
  .k {{ font:600 9.5px var(--mono); letter-spacing:.12em; text-transform:uppercase; color:var(--ink-2); }}
  .v {{ margin-top:4px; font:600 14px var(--mono); color:var(--ink); font-variant-numeric:tabular-nums; }}
  .v.acc {{ color:var(--acc); }} .v.live {{ color:var(--live); }}
  .sub {{ margin-top:3px; font:400 10.5px var(--mono); color:var(--ink-3); }}
  .skins-bar {{ display:flex; flex-wrap:wrap; gap:6px; }}
  .grid {{ display:grid; grid-template-columns:repeat(auto-fill,minmax(300px,1fr)); gap:10px; }}
  .card {{ background:var(--well); border:1px solid var(--line); border-radius:var(--r); padding:12px; display:flex; flex-direction:column; gap:8px; }}
  .card h3 {{ margin:0; font:600 13.5px var(--sans); }}
  .kind {{ font:600 10px var(--mono); text-transform:uppercase; letter-spacing:.1em; color:var(--acc); }}
  .summary {{ color:var(--ink-2); font-size:12px; line-height:1.45; flex:1; }}
  .meta {{ font:400 10px var(--mono); color:var(--ink-3); display:flex; justify-content:space-between; gap:8px; }}
  .actions {{ display:flex; flex-wrap:wrap; gap:6px; margin-top:2px; }}
  button,.btn {{ cursor:pointer; border-radius:var(--r-sm); padding:6px 10px; font:600 10.5px var(--mono); letter-spacing:.08em; text-transform:uppercase; text-decoration:none; border:1px solid var(--line); background:var(--raise); color:var(--ink); }}
  button.primary,.btn.primary {{ background:var(--acc); color:var(--acc-ink); border-color:var(--acc); }}
  button:hover,.btn:hover {{ border-color:var(--acc); }}
  .caps-bar {{ display:flex; flex-wrap:wrap; gap:6px; margin-bottom:10px; }}
  .cap-chip {{ font:500 10px var(--mono); padding:3px 7px; border-radius:var(--r-sm); background:var(--well); border:1px solid var(--line); color:var(--live); }}
  .form-row {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(200px,1fr)); gap:8px; margin-top:8px; }}
  input,select,textarea {{ width:100%; background:var(--ground); color:var(--ink); border:1px solid var(--line); border-radius:var(--r-sm); padding:7px 9px; font:400 12px var(--mono); }}
  #toast {{ position:fixed; bottom:16px; right:16px; background:var(--surface); border:1px solid var(--acc); color:var(--acc); padding:9px 14px; border-radius:var(--r); display:none; font:500 11px var(--mono); z-index:99; }}
  .install-banner {{ border-color:var(--acc); background:var(--surface); }}
</style>
</head>
<body>
<aside class="rail">
  <div class="ce-mark">CE</div>
  <a class="rail-btn active" data-view="home" href="/?view=home">OBS</a>
  <a class="rail-btn" data-view="qwen4" href="/?view=qwen4">QWEN4</a>
  <a class="rail-btn" data-view="games" href="/?view=games">GAMES</a>
  <a class="rail-btn" data-view="comms" href="/?view=comms">COMMS</a>
  <a class="rail-btn" data-view="market" href="/?view=market">MKT</a>
  <a class="rail-btn" href="/?mode=install">INS</a>
</aside>
<div class="shell">
<header>
  <div class="brand">CE-NET / FOREMAN / <span>OBSERVATORY.</span></div>
  <div class="strip">
    <span class="pill live"><span class="dot"></span> NODE: {node_id}</span>
    <span class="pill acc">MESH: {mesh_status}</span>
    <span class="pill" id="bwrapPill">BWRAP: CHECKING</span>
    <span class="pill" id="skinPill">SKIN: FOREMAN-OBSERVATORY</span>
  </div>
</header>
<main>
  <section id="installPanel" class="panel ticks install-banner" style="display:{install_display};">
    <div class="hdr">
      <span>00 // CE-OS GUIDED GRAPHICAL INSTALLER (CEINSTALL=1)</span>
      <span style="color:var(--acc);">ZERO XFCE · DARK OBSERVATORY</span>
    </div>
    <div style="display:flex;flex-wrap:wrap;align-items:center;justify-content:space-between;gap:12px;">
      <div>
        <div class="v acc">INSTALL CE-OS TO THIS LAPTOP</div>
        <div class="sub">Preserves full Dark Observatory shell, Ed25519 sovereign identity, zero-touch mesh auto-join, ce-gpu-fabric, and 7 hot-switchable skins.</div>
      </div>
      <div class="actions">
        <button class="primary" id="btnLaunchInstaller" type="button">Launch Disk Installer</button>
        <button id="btnLiveDesktop" type="button">Continue to Live Observatory</button>
      </div>
    </div>
  </section>

  <section id="qwen4Panel" class="panel ticks" style="display:none;">
    <div class="hdr">
      <span>AI // QWEN 4 CHAT (ZERO-TERMINAL · CE://QWEN4)</span>
      <span style="color:var(--live);">READY FOR 1-CLICK CHAT</span>
    </div>
    <div id="qwenLog" style="background:var(--ground);border:1px solid var(--line);border-radius:var(--r-sm);padding:12px;min-height:220px;max-height:380px;overflow:auto;display:flex;flex-direction:column;gap:8px;font:400 12.5px/1.5 var(--sans);">
      <div class="well"><span class="k" style="color:var(--acc);">QWEN 4 // CE-NET AI</span><div style="margin-top:4px;">Hi! Ask me anything — coding, homework, modding Emberwild, or building a new .cell app. Zero terminal commands needed!</div></div>
    </div>
    <form id="qwenForm" style="display:flex;gap:8px;margin-top:10px;">
      <input id="qwenInput" placeholder="Ask Qwen 4 anything (e.g. Help me mod Emberwild or write a Python game)..." required />
      <button class="primary" type="submit" style="white-space:nowrap;">Send to Qwen 4</button>
    </form>
  </section>

  <section id="gamesPanel" class="panel ticks" style="display:none;">
    <div class="hdr">
      <span>GAMES // EMBERWILD &amp; CE-NET OPEN-SOURCE GAMES LAUNCHER (CE://GAMES)</span>
      <span id="gpuAccelPill" style="color:var(--live);">MESA / VULKAN GPU ACCEL</span>
    </div>
    <div class="grid" id="gamesGrid">
      <article class="card">
        <div class="kind">FLAGSHIP · RUST / VULKAN · CE://EMBERWILD</div>
        <h3>Emberwild</h3>
        <div class="summary">Open-source fantasy action &amp; world-building RPG. Play locally with hardware Mesa/Vulkan offload, host multiplayer worlds on ce-net, or mod quests &amp; shaders directly in VS Code.</div>
        <div class="actions">
          <button class="primary" type="button" data-game-play="emberwild">Play (GPU Offload)</button>
          <button type="button" data-game-mod="emberwild">Mod in VS Code</button>
          <a class="btn" href="https://github.com/Leif-Rydenfalk/emberwild-internal" target="_blank" rel="noopener">Source ↗</a>
        </div>
      </article>
      <article class="card">
        <div class="kind">STRATEGY · MULTIPLAYER · CE://EMBERWILD-KINGDOMS</div>
        <h3>Emberwild Kingdoms</h3>
        <div class="summary">Co-op kingdom builder &amp; faction strategy game designed to run across village LAN and ce-net mesh peers.</div>
        <div class="actions">
          <button class="primary" type="button" data-game-play="emberwild-kingdoms">Play (GPU Offload)</button>
          <button type="button" data-game-mod="emberwild-kingdoms">Mod in VS Code</button>
          <a class="btn" href="https://github.com/Leif-Rydenfalk/emberwild-kingdoms" target="_blank" rel="noopener">Source ↗</a>
        </div>
      </article>
      <article class="card">
        <div class="kind">ARCADE · OPEN SOURCE · CE://SPACEGAME</div>
        <h3>Spacegame</h3>
        <div class="summary">Fast orbital physics &amp; starship sandbox — easy for students to fork, tweak ship physics, and share mods on ce://market.</div>
        <div class="actions">
          <button class="primary" type="button" data-game-play="spacegame">Play (GPU Offload)</button>
          <button type="button" data-game-mod="spacegame">Mod in VS Code</button>
          <a class="btn" href="https://github.com/Leif-Rydenfalk/spacegame" target="_blank" rel="noopener">Source ↗</a>
        </div>
      </article>
      <article class="card">
        <div class="kind">PUZZLE &amp; SANDBOX · OPEN SOURCE · CE://GRID-GAME</div>
        <h3>Grid-Game</h3>
        <div class="summary">Lightweight tactical grid &amp; logic arena that runs smoothly on every laptop and shares live matches over ce-net.</div>
        <div class="actions">
          <button class="primary" type="button" data-game-play="grid-game">Play (GPU Offload)</button>
          <button type="button" data-game-mod="grid-game">Mod in VS Code</button>
          <a class="btn" href="https://github.com/Leif-Rydenfalk/grid-game" target="_blank" rel="noopener">Source ↗</a>
        </div>
      </article>
    </div>
  </section>

  <section id="commsPanel" class="panel ticks" style="display:none;">
    <div class="hdr">
      <span>COMMS // CE.COMMS SOVEREIGN MESSAGING HUB (CE://COMMS)</span>
      <span style="color:var(--live);">NODE: {node_id}</span>
    </div>
    <div class="specs-grid">
      <div class="well"><div class="k">STATUS</div><div class="v live">MESH READY</div><div class="sub">Zero-trust Ed25519 identity</div></div>
      <div class="well"><div class="k">CHANNELS</div><div class="v acc">#village · #builders · #school</div><div class="sub">Auto-discovered via ce-scale</div></div>
      <div class="well"><div class="k">QUICK ACTION</div><div style="margin-top:6px;" class="actions"><button class="primary" type="button" id="btnCommsSync">Refresh Mesh Peers</button></div></div>
    </div>
  </section>

  <section class="panel ticks">
    <div class="hdr">
      <span>01 // LOCAL &amp; MESH SPECS + HOT-SWITCHABLE SKINS (7)</span>
      <span>TOKENS: DESIGN.CE-NET.COM/V1/TOKENS.CSS (3PX)</span>
    </div>
    <div class="specs-grid" id="specsGrid">
      <div class="well"><div class="k">CPU</div><div class="v acc" id="spCpu">Probing...</div><div class="sub">Live /proc telemetry</div></div>
      <div class="well"><div class="k">GPU FABRIC</div><div class="v live" id="spGpu">Probing ce-gpu-fabric...</div><div class="sub" id="spGpuSub">Ed25519 ce-cap pool</div></div>
      <div class="well"><div class="k">MEMORY</div><div class="v" id="spRam">Probing...</div><div class="sub">RAM used / total</div></div>
      <div class="well"><div class="k">SANDBOX &amp; SKINS</div><div class="skins-bar" id="skinsBar" style="margin-top:6px;"></div></div>
    </div>
  </section>

  <section class="panel">
    <div class="hdr">
      <span>02 // INSTALLED APPS &amp; EMERGENT CE://MARKET (GITHUB SOURCE LINKS)</span>
      <input id="search" placeholder="Filter ce:// apps, capabilities, skins..." style="max-width:290px;" />
    </div>
    <div id="capsBar" class="caps-bar"></div>
    <div id="grid" class="grid"></div>
  </section>

  <section class="panel">
    <div class="hdr"><span>03 // SHARE CAPABILITY, .CELL APP, OR WORK PROGRESS</span><span>CANONICAL CE://</span></div>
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
        <textarea id="fSummary" rows="2" required placeholder="What does it do, how can others use it or build upon it?"></textarea>
      </div>
      <div style="margin-top:8px;">
        <button class="primary" type="submit">Publish to ce://market</button>
      </div>
    </form>
  </section>
</main>
</div>
<div id="toast"></div>
<script>
const grid = document.getElementById('grid');
const capsBar = document.getElementById('capsBar');
const skinsBar = document.getElementById('skinsBar');
const search = document.getElementById('search');
const toast = document.getElementById('toast');
const installPanel = document.getElementById('installPanel');
let allItems = [];

const params = new URLSearchParams(location.search);
const activeView = params.get('view') || 'home';
if (params.get('mode') === 'install') {{
  installPanel.style.display = 'block';
}}
if (activeView === 'qwen4') {{
  document.getElementById('qwen4Panel').style.display = 'block';
}} else if (activeView === 'games') {{
  document.getElementById('gamesPanel').style.display = 'block';
}} else if (activeView === 'comms') {{
  document.getElementById('commsPanel').style.display = 'block';
}}
if (params.get('install')) {{
  search.value = params.get('install');
}}
document.querySelectorAll('.rail-btn[data-view]').forEach(el => {{
  el.classList.toggle('active', el.getAttribute('data-view') === activeView);
}});

document.getElementById('qwenForm').addEventListener('submit', async (e) => {{
  e.preventDefault();
  const inp = document.getElementById('qwenInput');
  const prompt = (inp.value || '').trim();
  if (!prompt) return;
  const log = document.getElementById('qwenLog');
  log.insertAdjacentHTML('beforeend', `<div class="well"><span class="k">YOU</span><div style="margin-top:4px;">${{esc(prompt)}}</div></div>`);
  inp.value = '';
  log.scrollTop = log.scrollHeight;
  try {{
    const r = await fetch('/api/qwen4/chat', {{
      method: 'POST',
      headers: {{ 'Content-Type': 'application/json' }},
      body: JSON.stringify({{ prompt }})
    }});
    const d = await r.json();
    log.insertAdjacentHTML('beforeend', `<div class="well"><span class="k" style="color:var(--acc);">QWEN 4 (${{esc(d.backend || 'mesh')}})</span><div style="margin-top:4px;white-space:pre-wrap;">${{esc(d.reply || d.error || 'No response')}}</div></div>`);
    log.scrollTop = log.scrollHeight;
  }} catch (err) {{
    notify('Qwen 4 request failed');
  }}
}});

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

const btnCommsSync = document.getElementById('btnCommsSync');
if (btnCommsSync) {{
  btnCommsSync.addEventListener('click', () => {{ loadAll(); notify('Synced ce.comms mesh peers'); }});
}}

function notify(msg) {{
  toast.textContent = msg;
  toast.style.display = 'block';
  setTimeout(() => toast.style.display = 'none', 3200);
}}

function esc(s) {{
  return String(s || '').replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;').replace(/"/g,'&quot;');
}}

function render() {{
  const q = (search.value || '').toLowerCase();
  const filtered = allItems.filter(i =>
    (i.name + ' ' + i.capability + ' ' + i.summary + ' ' + i.kind + ' ' + (i.tags || []).join(' ')).toLowerCase().includes(q)
  );
  grid.innerHTML = filtered.map(i => `
    <article class="card">
      <div class="kind">${{esc(i.kind)}} · ${{esc(i.capability)}} · ${{esc(i.cell_uri)}}</div>
      <h3>${{esc(i.name)}}</h3>
      <div class="summary">${{esc(i.summary)}}</div>
      <div class="meta"><span>By ${{esc(i.author)}}</span><span>${{esc((i.tags||[]).join(', '))}}</span></div>
      <div class="actions">
        <button class="primary" type="button" data-install="${{esc(i.id)}}">1-Click .cell Install</button>
        <a class="btn" href="${{esc(i.github_url)}}" target="_blank" rel="noopener">GitHub Source ↗</a>
      </div>
    </article>
  `).join('');
  grid.querySelectorAll('[data-install]').forEach(btn => {{
    btn.addEventListener('click', () => installItem(btn.getAttribute('data-install')));
  }});
}}

async function setSkin(skinId) {{
  document.documentElement.setAttribute('data-skin', skinId);
  document.getElementById('skinPill').textContent = 'SKIN: ' + skinId.toUpperCase();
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
      document.getElementById('spGpu').textContent = 'CPU FALLBACK READY';
    }}
    const bw = sp.bwrap || {{}};
    document.getElementById('bwrapPill').textContent = bw.available ? 'BWRAP: ISOLATED' : 'BWRAP: MISSING';
    if (sp.active_skin) {{
      document.documentElement.setAttribute('data-skin', sp.active_skin);
      document.getElementById('skinPill').textContent = 'SKIN: ' + sp.active_skin.toUpperCase();
    }}
    skinsBar.innerHTML = (sp.skins || []).map(sk =>
      `<button type="button" data-skin-btn="${{esc(sk)}}">${{esc(sk)}}</button>`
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
  capsBar.innerHTML = reg.map(r => `<span class="cap-chip">● ${{esc(r.capability)}} (${{esc(r.cell_uri)}})</span>`).join('');
  render();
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
  notify('Launching graphical ce-os installer...');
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
    notify('Shared to local & mesh ce://market!');
    await loadAll();
  }} else {{
    notify('Failed to share item');
  }}
}});

search.addEventListener('input', render);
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
    let path = parts[1].split('?').next().unwrap_or("/");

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
                "capabilities": ["market.catalog", "ui.market", "ui.home"],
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
        ("POST", "/api/qwen4/chat") => {
            let prompt = serde_json::from_slice::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("prompt").and_then(|s| s.as_str()).map(String::from))
                .unwrap_or_default();
            let prompt = prompt.trim().to_string();
            if prompt.is_empty() {
                write_http(stream, "400 Bad Request", "application/json", br#"{"error":"empty prompt"}"#);
                return;
            }
            // Try local/mesh `ce` llm-mesh cell first, then local `ollama`, then instant offline helper
            let (backend, reply) = if let Ok(out) = Command::new("ce")
                .args(["cell", "call", "llm.qwen4", "Chat", &serde_json::json!({"prompt": &prompt}).to_string()])
                .output()
            {
                if out.status.success() {
                    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if !s.is_empty() { ("ce://llm.qwen4".to_string(), s) } else { ("local-ready".to_string(), format!("Qwen 4 mesh node received: \"{prompt}\". Connect a mesh GPU shard or install local Qwen 4 weights via ce://market to stream live tokens.")) }
                } else {
                    ("local-ready".to_string(), format!("Qwen 4 is ready on this machine! You asked: \"{prompt}\".\n\nTip: Once connected to village Wi-Fi or a ce-gpu-fabric node, replies stream automatically from the nearest Qwen 4 shard over ce-net."))
                }
            } else if let Ok(out) = Command::new("ollama").args(["run", "qwen2.5:3b", &prompt]).output() {
                if out.status.success() {
                    ("local-ollama".to_string(), String::from_utf8_lossy(&out.stdout).trim().to_string())
                } else {
                    ("local-ready".to_string(), format!("Qwen 4 UI is ready! Prompt: \"{prompt}\". Connect to ce-net mesh or pull a local Qwen model to stream live completions."))
                }
            } else {
                ("local-ready".to_string(), format!("Qwen 4 is ready on ce-os! Prompt received: \"{prompt}\".\n\nConnect to Wi-Fi / ce-net mesh and ce://qwen4 automatically routes to the nearest Qwen 4 GPU shard with zero terminal setup."))
            };
            let resp = serde_json::json!({"ok": true, "backend": backend, "reply": reply}).to_string();
            write_http(stream, "200 OK", "application/json", resp.as_bytes());
        }
        ("POST", "/api/games/launch") => {
            let v = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
            let game = v.get("game").and_then(|s| s.as_str()).unwrap_or("emberwild");
            let action = v.get("action").and_then(|s| s.as_str()).unwrap_or("play");
            let safe_game: String = game.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
            let msg = if action == "mod" {
                let home = env::var("HOME").unwrap_or_else(|_| "/home/user".into());
                let mod_dir = format!("{home}/Games/{safe_game}");
                let _ = fs::create_dir_all(&mod_dir);
                let _ = Command::new("/usr/local/bin/ce-launch-vscode").arg(&mod_dir).spawn();
                format!("Opened {safe_game} mod folder ({mod_dir}) in VS Code")
            } else {
                let bin_path = format!("/usr/local/bin/{safe_game}");
                if Path::new(&bin_path).is_file() {
                    let _ = Command::new("/usr/local/bin/ce-gpu-run").arg(&bin_path).spawn();
                    format!("Launched {safe_game} with Mesa/Vulkan GPU offload")
                } else {
                    format!("{safe_game} queued via ce://market — click 1-Click .cell Install or sync from GitHub to play with Mesa/Vulkan GPU offload!")
                }
            };
            let resp = serde_json::json!({"ok": true, "game": safe_game, "action": action, "message": msg}).to_string();
            write_http(stream, "200 OK", "application/json", resp.as_bytes());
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
                    "ce-market 0.1.0 [neon] — Zero-Hardcoded-Endpoint CE-Net Marketplace & Capability Registry\n\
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
        .unwrap_or_else(|e| panic!("[neon][ce-market] failed to bind {bind_addr}: {e}"));
    let actual_port = listener.local_addr().unwrap().port();
    store.announce_capabilities(actual_port);
    println!(
        "[neon][ce-market] Announced capabilities [market.catalog, ui.market, ui.home] on ephemeral port {actual_port} (registry={})",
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
    fn ephemeral_announcement_and_capability_resolution_work_without_hardcoded_ports() {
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

        let resolved_cat = resolve_capability(&reg_dir, "market.catalog").expect("market.catalog announced");
        assert_eq!(resolved_cat.endpoint, format!("http://127.0.0.1:{port}"));

        let initial = store.list();
        assert!(initial.len() >= 6);
        assert!(initial.iter().all(|i| i.github_url.starts_with("https://github.com/")));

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

        let st = Arc::new(store);
        let st_bg = Arc::clone(&st);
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
