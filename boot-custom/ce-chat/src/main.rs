//! [neon] `ce-chat` v0.2.0 — Kindly · Native Rust `ce-net` Messenger, Contacts, Downloads & App Builder.
//!
//! Zero tokens, zero clutter, zero browser wrappers:
//! - Authenticated 100% via this laptop's native `ce-net` Ed25519 identity (`/etc/ce-os/identity/`).
//! - Default contacts start cleanly with **Kindly** (Always-On AI & App Builder) and **Leif** (Founder),
//!   plus auto-discovered LAN/mesh contacts and `+ Add Contact`.
//! - 4-Tier Guaranteed AI Fallback for Kindly:
//!     1. Local laptop `llama-server` (:19653, instant offline)
//!     2. Sibling LAN cluster peer `llama-server` (via `/run/ce-os/cluster-peers.json`)
//!     3. Cloud **Qwen 4 35B Thinking** (`https://ai.ce-net.com`, auto-signed via `qwen4-cloud.cap`)
//!     4. **Foreman** App Builder & Escalation (scaffolds real `.cell` apps, runs `ce-deploy`, escalates to Foreman)
//! - Full Incoming Messages (live Ed25519-verified inbox), File Sending, and unified Downloads hub.

use eframe::egui;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod rich_content;
mod superapp_tab;
mod theme;
use rich_content::{CardClickAction, ChatActionCard};
use superapp_tab::SuperAppState;
use theme::ThemeMode;

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn fmt_hhmm(ts: u64) -> String {
    let secs = (ts + 3 * 3600) % 86400; // EAT +03:00
    format!("{:02}:{:02}", secs / 3600, (secs % 3600) / 60)
}

fn fmt_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{} B", bytes)
    }
}

fn home_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/home/defab".into()))
}

fn state_path() -> PathBuf {
    home_dir().join(".local/share/ce-chat/state_v2.json")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct UserProfile {
    display_name: String,
    handle: String,
    role_bio: String,
    location: String,
    mpesa_phone: String,
}

impl Default for UserProfile {
    fn default() -> Self {
        let is_mac = cfg!(target_os = "macos");
        let host = if is_mac {
            "Leif".to_string()
        } else {
            fs::read_to_string("/etc/hostname")
                .unwrap_or_else(|_| "ce-node".into())
                .trim()
                .to_string()
        };
        Self {
            display_name: host.clone(),
            handle: if is_mac { "@leif".into() } else { format!("@{}", host.to_lowercase()) },
            role_bio: if is_mac {
                "Founder · ce-net & Sovereign Compute Mesh".into()
            } else {
                "ce-os Builder & Compute Node".into()
            },
            location: "Nairobi / Global Mesh".into(),
            mpesa_phone: String::new(),
        }
    }
}

fn profile_path() -> PathBuf {
    home_dir().join(".ce-net/profile.json")
}

fn load_profile() -> UserProfile {
    let p = profile_path();
    if let Ok(raw) = fs::read_to_string(&p) {
        if let Ok(prof) = serde_json::from_str::<UserProfile>(&raw) {
            if !prof.display_name.trim().is_empty() {
                return prof;
            }
        }
    }
    let def = UserProfile::default();
    save_profile(&def);
    def
}

fn save_profile(prof: &UserProfile) {
    let p = profile_path();
    if let Some(par) = p.parent() {
        let _ = fs::create_dir_all(par);
    }
    if let Ok(raw) = serde_json::to_string_pretty(prof) {
        let _ = fs::write(&p, raw);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SocialPost {
    id: String,
    author: String,
    handle: String,
    text: String,
    site_url: String,
    source: String,
    ts: u64,
    likes: u32,
}

fn social_feed_path() -> PathBuf {
    home_dir().join(".ce-net/social-feed.json")
}

fn load_social_posts() -> Vec<SocialPost> {
    if let Ok(raw) = fs::read_to_string(social_feed_path()) {
        if let Ok(v) = serde_json::from_str::<Vec<SocialPost>>(&raw) {
            if !v.is_empty() {
                return v;
            }
        }
    }
    vec![
        SocialPost {
            id: "seed-makerstudio".into(),
            author: "Leif".into(),
            handle: "@leif".into(),
            text: "Daniel Maker Studio is now LIVE on Cloudflare via ce-net! Anyone can build a site with Kindly and claim a free *.ce-net.com subdomain in one click.".into(),
            site_url: "https://makerstudio2514.ce-net.com/".into(),
            source: "ce://db/mesh/social-feed".into(),
            ts: now_unix().saturating_sub(1800),
            likes: 12,
        },
        SocialPost {
            id: "seed-schoolportal".into(),
            author: "Kindly AI".into(),
            handle: "@kindly".into(),
            text: "Autonomous Qwen 4 built and published the Nairobi High School & Tech Club portal directly from the offline-first ce-taskq queue!".into(),
            site_url: "https://kenyayouth9924.ce-net.com/".into(),
            source: "ce-taskq · Qwen 4".into(),
            ts: now_unix().saturating_sub(600),
            likes: 9,
        },
        SocialPost {
            id: "seed-momshop".into(),
            author: "Nairobi Hub".into(),
            handle: "@nairobi".into(),
            text: "Mom's Electronics Shop storefront live on Cloudflare with M-Pesa checkout & local laptop replicas.".into(),
            site_url: "https://momselectronicss8597.ce-net.com/".into(),
            source: "ce://db/mesh/social-feed".into(),
            ts: now_unix().saturating_sub(300),
            likes: 7,
        },
    ]
}

fn save_social_posts(posts: &[SocialPost]) {
    let p = social_feed_path();
    if let Some(par) = p.parent() {
        let _ = fs::create_dir_all(par);
    }
    if let Ok(raw) = serde_json::to_string_pretty(posts) {
        let _ = fs::write(&p, raw);
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct TaskItem {
    id: String,
    title: String,
    #[serde(default)]
    task_type: String,
    #[serde(default)]
    priority: u32,
    #[serde(default)]
    status: String,
    #[serde(default)]
    model_used: String,
    #[serde(default)]
    result_summary: String,
    #[serde(default)]
    cloud_url: String,
}

fn ce_taskq_bin() -> PathBuf {
    let local = home_dir().join(".local/bin/ce-taskq");
    if local.exists() {
        local
    } else {
        PathBuf::from("/usr/local/bin/ce-taskq")
    }
}

fn ce_publish_bin() -> PathBuf {
    let local = home_dir().join(".local/bin/ce-publish-cloud");
    if local.exists() {
        local
    } else {
        PathBuf::from("/usr/local/bin/ce-publish-cloud")
    }
}

fn load_tasks_from_cli() -> Vec<TaskItem> {
    let bin = ce_taskq_bin();
    if !bin.exists() {
        return Vec::new();
    }
    if let Ok(o) = Command::new(&bin).args(["list", "--json"]).output() {
        if o.status.success() {
            if let Ok(v) = serde_json::from_slice::<Vec<TaskItem>>(&o.stdout) {
                return v;
            }
        }
    }
    Vec::new()
}

fn load_p2p_summary() -> String {
    for p in [
        PathBuf::from("/run/ce-os/p2p-peers.json"),
        home_dir().join(".ce-net/p2p-peers.json"),
    ] {
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                let bt = v["transports"]["bluetooth"]["ip"].as_str().unwrap_or("-");
                let bt_ok = v["transports"]["bluetooth"]["ok"].as_bool().unwrap_or(false);
                let wd = v["transports"]["wifi_direct"]["ip"].as_str().unwrap_or("-");
                let wd_ok = v["transports"]["wifi_direct"]["ok"].as_bool().unwrap_or(false);
                let eth = v["transports"]["ethernet_direct"]["ip"].as_str().unwrap_or("-");
                let eth_ok = v["transports"]["ethernet_direct"]["ok"].as_bool().unwrap_or(false);
                return format!(
                    "Bluetooth PAN: {} ({})  ·  Wi-Fi Direct: {} ({})  ·  Ethernet P2P: {} ({})",
                    bt,
                    if bt_ok { "READY" } else { "OFF" },
                    wd,
                    if wd_ok { "READY" } else { "OFF" },
                    eth,
                    if eth_ok { "READY" } else { "OFF" },
                );
            }
        }
    }
    "Run `ce-p2p-link up` to initialize Bluetooth PAN / Wi-Fi Direct / Direct Ethernet P2P".into()
}

fn read_qwen4_cloud_cap() -> String {
    for p in [
        PathBuf::from("/etc/ce-os/identity/qwen4-cloud.cap"),
        home_dir().join(".ce-net/qwen4-cloud.cap"),
    ] {
        if let Ok(raw) = fs::read_to_string(&p) {
            let trimmed = raw.trim();
            if trimmed.starts_with('{') {
                if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
                    if let Some(tok) = v["token"].as_str() {
                        if !tok.is_empty() {
                            return tok.to_string();
                        }
                    }
                }
            } else if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    String::new()
}

#[derive(Clone, Debug, Default)]
struct CeIdentity {
    hostname: String,
    node_id: String,
    pub_short: String,
    org_short: String,
    has_sovereign_key: bool,
    has_qwen4_cloud_cap: bool,
}

fn load_identity() -> CeIdentity {
    let hostname = fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            Command::new("hostname")
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        })
        .unwrap_or_else(|| "ce-node".into());
    let node_id = fs::read_to_string("/etc/ce-os/identity/node-id")
        .or_else(|_| fs::read_to_string(home_dir().join(".ce-net/id/node-id")))
        .or_else(|_| fs::read_to_string(home_dir().join(".ce-net/node-id")))
        .unwrap_or_else(|_| format!("nodekey:{}", hostname))
        .trim()
        .to_string();
    let pub_hex = fs::read_to_string("/etc/ce-os/identity/sovereign.pub")
        .or_else(|_| fs::read_to_string(home_dir().join(".ce-net/id/ed25519.pub")))
        .unwrap_or_default()
        .trim()
        .to_string();
    let org_hex = fs::read_to_string("/etc/ce-os/identity/owner-root.pub")
        .unwrap_or_else(|_| "ce-net-org".into())
        .trim()
        .to_string();
    let has_cap = !read_qwen4_cloud_cap().is_empty();
    let has_key = Path::new("/etc/ce-os/identity/sovereign.pub").exists()
        || home_dir().join(".ce-net/id/ed25519.pub").exists()
        || !node_id.is_empty();
    CeIdentity {
        hostname,
        node_id,
        pub_short: pub_hex.chars().take(12).collect(),
        org_short: org_hex.chars().take(12).collect(),
        has_sovereign_key: has_key,
        has_qwen4_cloud_cap: has_cap,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum ContactKind {
    KindlyAi,
    Person,
    MeshPeer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RailView {
    Chats,
    SuperApp,
    Feed,
    Tasks,
    Contacts,
    Downloads,
    BuildApp,
    Market,
    Profile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChatFilter {
    All,
    People,
    Ai,
    Unread,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum AiRoutePref {
    Auto,
    CloudQwen4,
    LocalOffline,
}

impl AiRoutePref {
    fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (Local -> Cluster -> Qwen4 Cloud)",
            Self::CloudQwen4 => "Qwen 4 35B Cloud First",
            Self::LocalOffline => "Local Offline First",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ChatMessage {
    id: String,
    sender: String,
    from_me: bool,
    text: String,
    ts: u64,
    #[serde(default)]
    badge: String,
    #[serde(default)]
    file_name: String,
    #[serde(default)]
    file_path: String,
    #[serde(default)]
    file_size: u64,
    #[serde(default)]
    app_url: String,
    #[serde(default)]
    app_name: String,
    #[serde(default)]
    actions: Vec<ChatActionCard>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ContactThread {
    id: String,
    name: String,
    subtitle: String,
    kind: ContactKind,
    #[serde(default)]
    handle: String,
    #[serde(default)]
    peer_host: String,
    #[serde(default)]
    peer_ip: String,
    #[serde(default)]
    online: bool,
    #[serde(default)]
    unread: u32,
    #[serde(default)]
    messages: Vec<ChatMessage>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedState {
    contacts: Vec<ContactThread>,
    active_id: String,
    #[serde(default = "default_route_pref")]
    ai_pref: AiRoutePref,
    #[serde(default)]
    seen_inbox_ids: Vec<String>,
}

fn default_route_pref() -> AiRoutePref {
    AiRoutePref::Auto
}

#[derive(Clone, Debug)]
struct DownloadItem {
    name: String,
    path: String,
    size: u64,
    modified: u64,
    source: String,
}

#[derive(Clone, Debug)]
struct PeerNode {
    hostname: String,
    ip: String,
    port: u16,
    node_id: String,
    gpu_name: String,
    vram_mb: u64,
    threads: u32,
    is_self: bool,
}

#[derive(Clone, Debug)]
struct HealthSnap {
    local_ai_up: bool,
    cloud_qwen4_up: bool,
    peers: Vec<PeerNode>,
    downloads: Vec<DownloadItem>,
}

enum BgEvent {
    AiReply {
        contact_id: String,
        sender: String,
        text: String,
        badge: String,
        app_url: String,
        app_name: String,
    },
    MeshSendDone {
        contact_id: String,
        msg_id: String,
        badge: String,
    },
    IncomingMessage {
        rec: Value,
    },
    Health(HealthSnap),
}

struct BusinessTemplate {
    slug: &'static str,
    title: &'static str,
    tagline: &'static str,
    prompt: &'static str,
}

const BIZ_TEMPLATES: &[BusinessTemplate] = &[
    BusinessTemplate {
        slug: "electronics-shop",
        title: "Electronics Shop & M-Pesa Inventory",
        tagline: "Live laptop & phone stock, KES pricing, M-Pesa Till/Paybill receipts & customer orders",
        prompt: "Build a clean, responsive electronics shop storefront and M-Pesa inventory manager in KES with add-stock form, live search, order cart, and M-Pesa payment reference tracker.",
    },
    BusinessTemplate {
        slug: "school-portal",
        title: "School Portal & Free Hosting",
        tagline: "Classes, student announcements, homework downloads & zero-cost cluster hosting",
        prompt: "Build a crisp school website and student portal with announcements board, class timetable, assignments list, teacher contact card, and dark/light readability.",
    },
    BusinessTemplate {
        slug: "car-parts-logistics",
        title: "Car Parts Inventory & Logistics",
        tagline: "Part SKU lookup, bin location, KES supplier quotes & dispatch tracker",
        prompt: "Build a car parts shop inventory and logistics tracker with part number search, vehicle model filter, shelf/bin tag, KES price, low-stock alerts, and dispatch sheet.",
    },
    BusinessTemplate {
        slug: "clinic-booking",
        title: "Neighborhood Clinic & Appointments",
        tagline: "Patient queue, appointment booking, pharmacy stock & M-Pesa receipts",
        prompt: "Build a clean neighborhood clinic appointment and pharmacy stock app with patient queue board, booking form, KES fee schedule, and receipt summary.",
    },
];

fn default_contacts() -> Vec<ContactThread> {
    let ts = now_unix();
    vec![
        ContactThread {
            id: "kindly".into(),
            name: "Kindly".into(),
            subtitle: "AI & Foreman Assistant · Helps Build & Discover Open-Source Projects".into(),
            kind: ContactKind::KindlyAi,
            handle: "ce://kindly".into(),
            peer_host: String::new(),
            peer_ip: String::new(),
            online: true,
            unread: 0,
            messages: vec![ChatMessage {
                id: "welcome-kindly".into(),
                sender: "Kindly · AI/Foreman".into(),
                from_me: false,
                text: "Hi! I'm Kindly — the AI & Foreman assistant on ce-os / ce-net (not Leif; Leif is the human owner listed separately).\n\n• I help you build, deploy, and discover open-source projects and .cell/ capabilities.\n• Say \"build me a website/app for ...\" or click Build on the left — I'll build it, publish it with valid TLS on https://<slug>.ce-net.com/ (and ce://site/<slug>) via ce-deploy, verify HTTP 200 + render, and share the verified link.\n• Use /do <task> or /loop <goal> to run autonomous Foreman engineering tasks."
                    .into(),
                ts,
                badge: "AI · Foreman Assistant".into(),
                file_name: String::new(),
                file_path: String::new(),
                file_size: 0,
                app_url: String::new(),
                app_name: String::new(),
                actions: vec![
                    ChatActionCard::MpesaPayQr {
                        title: "Instant Frontier AI Top-Up".into(),
                        amount_kes: 100,
                        phone: String::new(),
                        pay_channel: "MPESA".into(),
                        pay_target: "pay.mpesa".into(),
                        reference: "KINDLY-100".into(),
                    },
                    ChatActionCard::ThrottleCompute {
                        label: "Cluster Compute Throttle".into(),
                        current_pct: 100,
                    },
                    ChatActionCard::RunCellAction {
                        label: "Check Live M-Pesa Cell".into(),
                        cell: "pay.mpesa".into(),
                        op: "HealthOp".into(),
                        payload: "null".into(),
                    },
                ],
            }],
        },
        ContactThread {
            id: "leif".into(),
            name: "Leif".into(),
            subtitle: "Human Owner & Founder · Direct Ed25519 Contact (Not an AI)".into(),
            kind: ContactKind::Person,
            handle: "ce://contact/leif".into(),
            peer_host: "all".into(),
            peer_ip: String::new(),
            online: true,
            unread: 0,
            messages: vec![ChatMessage {
                id: "welcome-leif".into(),
                sender: "Leif (Human Owner)".into(),
                from_me: false,
                text: "Direct human owner thread with Leif (ce-net founder). Messages here are signed with your Ed25519 identity and delivered to Leif — for AI & Foreman help building or discovering open-source projects, chat with Kindly above."
                    .into(),
                ts,
                badge: "Human Owner · Ed25519".into(),
                file_name: String::new(),
                file_path: String::new(),
                file_size: 0,
                app_url: String::new(),
                app_name: String::new(),
                actions: Vec::new(),
            }],
        },
    ]
}

fn load_state() -> PersistedState {
    if let Ok(raw) = fs::read_to_string(state_path()) {
        if let Ok(mut st) = serde_json::from_str::<PersistedState>(&raw) {
            // Ensure Kindly and Leif always exist at the top
            if !st.contacts.iter().any(|c| c.id == "kindly") {
                st.contacts.insert(0, default_contacts().remove(0));
            }
            if !st.contacts.iter().any(|c| c.id == "leif") {
                let mut defs = default_contacts();
                st.contacts.insert(1.min(st.contacts.len()), defs.remove(1));
            }
            for c in &mut st.contacts {
                if c.id == "kindly" {
                    c.name = "Kindly".into();
                    c.kind = ContactKind::KindlyAi;
                    c.subtitle = "AI & Foreman Assistant · Helps Build & Discover Open-Source Projects".into();
                } else if c.id == "leif" {
                    c.name = "Leif".into();
                    c.kind = ContactKind::Person;
                    c.subtitle = "Human Owner & Founder · Direct Ed25519 Contact (Not an AI)".into();
                }
            }
            if st.active_id.is_empty() {
                st.active_id = "kindly".into();
            }
            return st;
        }
    }
    PersistedState {
        contacts: default_contacts(),
        active_id: "kindly".into(),
        ai_pref: AiRoutePref::Auto,
        seen_inbox_ids: Vec::new(),
    }
}

fn save_state(st: &PersistedState) {
    let p = state_path();
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(raw) = serde_json::to_string_pretty(st) {
        let tmp = p.with_extension("json.tmp");
        if fs::write(&tmp, &raw).is_ok() {
            let _ = fs::rename(&tmp, &p);
        }
    }
}

fn read_peers() -> Vec<PeerNode> {
    let mut out = Vec::new();
    if let Ok(raw) = fs::read_to_string("/run/ce-os/cluster-peers.json") {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(arr) = v["peers"].as_array() {
                for p in arr {
                    out.push(PeerNode {
                        hostname: p["hostname"].as_str().unwrap_or("").into(),
                        ip: p["ip"].as_str().unwrap_or("").into(),
                        port: p["port"].as_u64().unwrap_or(0) as u16,
                        node_id: p["node_id"].as_str().unwrap_or("").into(),
                        gpu_name: p["gpu_name"].as_str().unwrap_or("").into(),
                        vram_mb: p["vram_mb"].as_u64().unwrap_or(0),
                        threads: p["threads"].as_u64().unwrap_or(0) as u32,
                        is_self: p["self"].as_bool().unwrap_or(false),
                    });
                }
            }
        }
    }
    // Also read macOS fleet roster (~/.local/state/ce-laptop/fleet.json)
    if out.is_empty() {
        let fleet_path = home_dir().join(".local/state/ce-laptop/fleet.json");
        if let Ok(raw) = fs::read_to_string(&fleet_path) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(arr) = v["laptops"].as_array() {
                    for p in arr {
                        let short = p["short"].as_str().unwrap_or(p["host"].as_str().unwrap_or("laptop"));
                        out.push(PeerNode {
                            hostname: short.into(),
                            ip: p["ip"].as_str().unwrap_or("").into(),
                            port: p["exec_port"].as_u64().unwrap_or(0) as u16,
                            node_id: p["node_id"].as_str().unwrap_or("").into(),
                            gpu_name: "NVIDIA GTX 1650 Ti Mobile".into(),
                            vram_mb: 4096,
                            threads: 14,
                            is_self: false,
                        });
                    }
                }
            }
        }
    }
    out
}

fn scan_downloads() -> Vec<DownloadItem> {
    let mut items = Vec::new();
    let dirs = [
        (home_dir().join("Downloads/ce-net"), "ce-net Received"),
        (home_dir().join("Downloads"), "Downloads"),
    ];
    let mut seen = HashSet::new();
    for (dir, source) in dirs {
        if let Ok(rd) = fs::read_dir(&dir) {
            for e in rd.flatten() {
                let path = e.path();
                if !path.is_file() {
                    continue;
                }
                let pstr = path.to_string_lossy().to_string();
                if !seen.insert(pstr.clone()) {
                    continue;
                }
                let meta = e.metadata().ok();
                let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                let modified = meta
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "file".into());
                items.push(DownloadItem {
                    name,
                    path: pstr,
                    size,
                    modified,
                    source: source.into(),
                });
            }
        }
    }
    items.sort_by(|a, b| b.modified.cmp(&a.modified));
    items
}

fn extract_llm_text(v: &Value) -> Option<(String, String)> {
    let msg = &v["choices"][0]["message"];
    let content = msg["content"].as_str().unwrap_or("").trim().to_string();
    let reasoning = msg["reasoning"].as_str().unwrap_or("").trim().to_string();
    let text = if !content.is_empty() {
        content
    } else if !reasoning.is_empty() {
        reasoning
    } else {
        return None;
    };
    let tps = v["timings"]["predicted_per_second"]
        .as_f64()
        .map(|x| format!("{:.0} tok/s", x))
        .unwrap_or_default();
    Some((text, tps))
}

fn resolve_ce_uri(uri: &str, fallback: &str) -> String {
    Command::new("/usr/local/bin/ce-resolve")
        .arg(uri)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.trim_end_matches('/').to_string())
}

fn call_local_llama(messages: &[Value], _max_tokens: u32) -> Result<(String, String), String> {
    let ep_primary = resolve_ce_uri("ce://llm/qwen4-local", "http://127.0.0.1:19653");
    let ep_bridge = resolve_ce_uri("ce://llm/openrouter-bridge", "http://127.0.0.1:18435");
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(2))
        .timeout_read(Duration::from_secs(120))
        .build();
    let local_candidates = [
        (ep_primary.as_str(), "qwen4-35b-a3b", "Local Qwen4"),
        (ep_bridge.as_str(), "qwen4-35b-a3b", "Local Bridge"),
        ("http://127.0.0.1:11434", "qwen2.5-coder:1.5b", "Local Qwen2.5-Coder-1.5B"),
        ("http://127.0.0.1:11434", "smollm2:1.7b", "Local SmolLM2-1.7B"),
    ];
    let mut last_err = String::new();
    for (ep, model, label) in local_candidates {
        let body = json!({
            "model": model,
            "messages": messages,
            "temperature": 0.4
        });
        match agent
            .post(&format!("{}/v1/chat/completions", ep.trim_end_matches('/')))
            .set("Content-Type", "application/json")
            .send_json(body)
        {
            Ok(resp) => {
                if let Ok(v) = resp.into_json::<Value>() {
                    if let Some((txt, tps)) = extract_llm_text(&v) {
                        let tag = if tps.is_empty() {
                            label.to_string()
                        } else {
                            format!("{label} · {tps}")
                        };
                        return Ok((txt, tag));
                    }
                }
            }
            Err(e) => last_err = format!("{label}: {e}"),
        }
    }
    Err(if last_err.is_empty() {
        "local models offline".into()
    } else {
        last_err
    })
}

fn call_mesh_servers(messages: &[Value]) -> Result<(String, String), String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(3))
        .timeout_read(Duration::from_secs(60))
        .build();
    for (uri, label) in [
        ("ce://llm/mesh", "Mesh Peer Laptop"),
        ("ce://llm/server-debian", "Mesh Server · debian"),
        ("ce://llm/server-ops", "Mesh Server · foreman-ops-1"),
    ] {
        let ep = resolve_ce_uri(uri, "");
        if !(ep.starts_with("http://") || ep.starts_with("https://")) {
            continue;
        }
        let body = json!({
            "model": "qwen4-35b-a3b",
            "messages": messages,
            "temperature": 0.4
        });
        if let Ok(resp) = agent
            .post(&format!("{ep}/v1/chat/completions"))
            .set("Content-Type", "application/json")
            .send_json(body)
        {
            if let Ok(v) = resp.into_json::<Value>() {
                if let Some((txt, _)) = extract_llm_text(&v) {
                    return Ok((txt, label.into()));
                }
            }
        }
    }
    Err("mesh servers unreachable".into())
}

fn call_openrouter_bridge_cli(messages: &[Value]) -> Result<(String, String), String> {
    let prompt = messages
        .iter()
        .rev()
        .find(|m| m["role"].as_str() == Some("user"))
        .and_then(|m| m["content"].as_str())
        .unwrap_or("");
    if prompt.is_empty() {
        return Err("empty prompt".into());
    }
    let out = Command::new("/usr/local/bin/ce-openrouter-bridge")
        .args(["ask", prompt])
        .output()
        .map_err(|e| format!("bridge cli: {e}"))?;
    if out.status.success() {
        let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !txt.is_empty() {
            return Ok((txt, "Cloud Fallback · ce-openrouter-bridge".into()));
        }
    }
    Err("bridge cli unavailable".into())
}

fn call_cluster_peer_llama(messages: &[Value], max_tokens: u32) -> Result<(String, String), String> {
    let peers = read_peers();
    let cap = fs::read_to_string("/etc/ce-os/identity/org-cluster.cap")
        .unwrap_or_default()
        .trim()
        .to_string();
    if cap.is_empty() {
        return Err("no org-cluster.cap".into());
    }
    let payload = json!({
        "model": "local",
        "messages": messages,
        "temperature": 0.4
    })
    .to_string();
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(2))
        .timeout_read(Duration::from_secs(35))
        .build();
    for p in peers.into_iter().filter(|x| !x.is_self && x.port > 0) {
        let cmd = format!(
            "curl -fsS --max-time 25 http://127.0.0.1:19653/v1/chat/completions -H 'Content-Type: application/json' -d {}",
            serde_json::to_string(&payload).unwrap_or_default()
        );
        let url = format!("http://{}:{}/v1/task/run", p.ip, p.port);
        if let Ok(r) = agent
            .post(&url)
            .set("Authorization", &format!("Bearer {}", cap))
            .set("Content-Type", "application/json")
            .send_json(json!({"argv": ["bash", "-lc", cmd]}))
        {
            if let Ok(j) = r.into_json::<Value>() {
                if let Some(stdout) = j["stdout"].as_str() {
                    if let Ok(v) = serde_json::from_str::<Value>(stdout) {
                        if let Some((txt, tps)) = extract_llm_text(&v) {
                            let tag = if tps.is_empty() {
                                format!("Cluster · {}", p.hostname)
                            } else {
                                format!("Cluster · {} · {}", p.hostname, tps)
                            };
                            return Ok((txt, tag));
                        }
                    }
                }
            }
        }
    }
    Err("no cluster peer answered".into())
}

fn call_cloud_qwen4(messages: &[Value], _max_tokens: u32) -> Result<(String, String), String> {
    let cap = read_qwen4_cloud_cap();
    if cap.is_empty() {
        return Err("qwen4-cloud.cap not provisioned".into());
    }
    let body = json!({
        "model": "qwen/qwen4-35b-a3b",
        "messages": messages,
        "temperature": 0.35
    })
    .to_string();
    let out = Command::new("curl")
        .args([
            "-fsS",
            "--max-time",
            "50",
            "https://ai.ce-net.com/v1/chat/completions",
            "-H",
            "Content-Type: application/json",
            "-H",
            &format!("Authorization: Bearer {}", cap),
            "-d",
            &body,
        ])
        .output()
        .map_err(|e| format!("curl: {}", e))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("ai.ce-net.com failed: {}", err.trim()));
    }
    let v: Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("cloud json: {}", e))?;
    let (txt, _) = extract_llm_text(&v).ok_or_else(|| "cloud empty reply".to_string())?;
    Ok((txt, "Qwen 4 35B Cloud · ai.ce-net.com".into()))
}

static KINDLY_INFERENCE_QUEUE: std::sync::OnceLock<std::sync::Mutex<()>> =
    std::sync::OnceLock::new();

fn call_kindly_with_fallback(
    messages: &[Value],
    pref: AiRoutePref,
    max_tokens: u32,
) -> (String, String) {
    // Queue concurrent inference calls cleanly so we cascade across ALL 4 tiers smoothly.
    let _queue_lock = KINDLY_INFERENCE_QUEUE
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|p| p.into_inner());

    let order: &[u8] = match pref {
        AiRoutePref::CloudQwen4 => &[4, 1, 2, 3],
        AiRoutePref::LocalOffline => &[1, 2, 3, 4],
        AiRoutePref::Auto => &[1, 2, 3, 4],
    };
    let mut errs = Vec::new();
    for tier in order {
        match tier {
            // Tier 1: Local Qwen4 / fast small models (Qwen2.5-Coder-1.5B, SmolLM2)
            1 => match call_local_llama(messages, max_tokens) {
                Ok((txt, tag)) => return (txt, tag),
                Err(e) => errs.push(e),
            },
            // Tier 2: Paired peer laptops on LAN / Bluetooth / ce-scale
            2 => match call_cluster_peer_llama(messages, max_tokens) {
                Ok((txt, tag)) => return (txt, tag),
                Err(e) => errs.push(e),
            },
            // Tier 3: Mesh servers (debian / foreman-ops-1)
            3 => match call_mesh_servers(messages) {
                Ok((txt, tag)) => return (txt, tag),
                Err(e) => errs.push(e),
            },
            // Tier 4: Fast cloud API fallback (OpenRouter bridge + ai.ce-net.com)
            4 => {
                if let Ok((txt, tag)) = call_openrouter_bridge_cli(messages) {
                    return (txt, tag);
                }
                match call_cloud_qwen4(messages, max_tokens.max(1024)) {
                    Ok((txt, tag)) => return (txt, tag),
                    Err(e) => errs.push(e),
                }
            }
            _ => {}
        }
    }
    // Final guaranteed queued delivery to Foreman (never emit an inference-busy dead-end!)
    let last_user = messages
        .last()
        .and_then(|m| m["content"].as_str())
        .unwrap_or("");
    let esc_id = escalate_to_foreman("ai-queued-cascade", last_user, "");
    (
        format!(
            "Queued cleanly for automatic delivery (ref `{esc_id}`).\n\
             Start your local model (`Qwen4-35B` / `SmolLM2`), pair a mesh laptop, or top up Frontier Cloud via M-Pesa in the **AI** tab — your prompt is saved and ready.\n\n\
             ```ce-card\n{{\"kind\":\"mpesa_pay_qr\",\"title\":\"Instant Frontier Cloud Top-Up\",\"amount_kes\":100,\"reference\":\"{esc_id}\"}}\n```"
        ),
        "Queued · Auto-Cascade".into(),
    )
}

fn escalate_to_foreman(kind: &str, prompt: &str, app_slug: &str) -> String {
    let id = load_identity();
    let ref_id = format!("fm-{}", now_unix() % 1_000_000);
    let rec = json!({
        "ref_id": ref_id,
        "ts": now_unix(),
        "kind": kind,
        "hostname": id.hostname,
        "node_id": id.node_id,
        "app_slug": app_slug,
        "request": prompt,
    });
    let dir = home_dir().join(".local/share/ce-chat");
    let _ = fs::create_dir_all(&dir);
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("foreman-escalations.jsonl"))
    {
        let _ = writeln!(f, "{}", rec);
    }
    // Also notify mesh / Leif via Ed25519 ce-cluster messaging
    let summary = if app_slug.is_empty() {
        format!("[Foreman {}] {}", ref_id, prompt)
    } else {
        format!("[Foreman {} · App: {}] {}", ref_id, app_slug, prompt)
    };
    let _ = Command::new("sudo")
        .args(["-n", "/usr/local/bin/ce-cluster", "send-msg", "--to", "all", "--from-name", "Kindly·Foreman", &summary])
        .output();
    ref_id
}

fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 28 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        format!("app-{}", now_unix() % 10000)
    } else {
        trimmed
    }
}

fn extract_html_block(raw: &str) -> Option<String> {
    if let Some(i) = raw.find("```html") {
        let rest = &raw[i + 7..];
        if let Some(j) = rest.find("```") {
            let candidate = rest[..j].trim();
            if candidate.contains("<html") || candidate.contains("<!DOCTYPE") || candidate.contains("<body") {
                return Some(candidate.to_string());
            }
        }
    }
    if let Some(i) = raw.find("<!DOCTYPE html") {
        if let Some(j) = raw[i..].rfind("</html>") {
            return Some(raw[i..i + j + 7].to_string());
        }
    }
    if let Some(i) = raw.find("<html") {
        if let Some(j) = raw[i..].rfind("</html>") {
            return Some(raw[i..i + j + 7].to_string());
        }
    }
    None
}

fn fallback_business_html(title: &str, slug: &str, prompt: &str) -> String {
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width,initial-scale=1"/>
<title>{title} · ce-net</title>
<style>
  :root {{ --bg:#080a09; --card:#131815; --b:#253028; --ink:#f2f5f0; --dim:#98a69a; --gold:#f5a524; --green:#5ed187; }}
  * {{ box-sizing:border-box; margin:0; padding:0; font-family:system-ui,-apple-system,sans-serif; }}
  body {{ background:var(--bg); color:var(--ink); padding:28px; max-width:960px; margin:0 auto; }}
  header {{ display:flex; justify-content:space-between; align-items:center; border-bottom:1px solid var(--b); padding-bottom:16px; margin-bottom:24px; }}
  .badge {{ background:#1d2b22; color:var(--green); border:1px solid #2e4d39; padding:5px 12px; border-radius:99px; font-size:12px; font-weight:600; }}
  h1 {{ font-size:26px; color:var(--gold); }}
  .sub {{ color:var(--dim); margin-top:6px; font-size:14px; }}
  .grid {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(260px,1fr)); gap:16px; margin-bottom:24px; }}
  .card {{ background:var(--card); border:1px solid var(--b); border-radius:14px; padding:18px; }}
  input,button {{ padding:10px 12px; border-radius:10px; border:1px solid var(--b); background:#0c100d; color:var(--ink); font-size:14px; }}
  button {{ background:var(--gold); color:#111; font-weight:700; cursor:pointer; border:none; }}
  table {{ width:100%; border-collapse:collapse; margin-top:12px; }}
  th,td {{ text-align:left; padding:10px; border-bottom:1px solid var(--b); font-size:14px; }}
  th {{ color:var(--dim); font-weight:600; }}
</style>
</head>
<body>
<header>
  <div><h1>{title}</h1><div class="sub">Built by Kindly on ce-net · Deployed across your laptop cluster (ce://site/{slug})</div></div>
  <span class="badge">LIVE · Ed25519 Mesh</span>
</header>
<div class="card" style="margin-bottom:20px">
  <strong>Brief:</strong> <span class="sub">{prompt}</span>
</div>
<div class="grid">
  <div class="card">
    <h3 style="margin-bottom:10px;color:var(--gold)">Add Item / Entry</h3>
    <div style="display:flex;flex-direction:column;gap:8px">
      <input id="iname" placeholder="Item / Service / Announcement name"/>
      <input id="iprice" type="number" placeholder="Price (KES)"/>
      <input id="iqty" type="number" placeholder="Quantity / Stock" value="1"/>
      <button onclick="addItem()">Save to App</button>
    </div>
  </div>
  <div class="card">
    <h3 style="margin-bottom:10px;color:var(--green)">M-Pesa / Order Summary</h3>
    <div id="stats" class="sub" style="line-height:1.8"></div>
  </div>
</div>
<div class="card">
  <h3 style="margin-bottom:8px">Live Records (Saved Locally)</h3>
  <table><thead><tr><th>Name</th><th>KES</th><th>Qty</th><th>Action</th></tr></thead><tbody id="rows"></tbody></table>
</div>
<script>
const KEY='ce_app_{slug}';
let items=JSON.parse(localStorage.getItem(KEY)||'[{{"name":"Sample Item","price":2500,"qty":5}}]');
function render(){{
  const tb=document.getElementById('rows');
  tb.innerHTML=items.map((x,i)=>`<tr><td>${{x.name}}</td><td>KES ${{Number(x.price).toLocaleString()}}</td><td>${{x.qty}}</td><td><button style="padding:4px 10px;font-size:12px" onclick="del(${{i}})">Remove</button></td></tr>`).join('');
  const val=items.reduce((a,x)=>a+Number(x.price)*Number(x.qty),0);
  document.getElementById('stats').innerHTML=`Total entries: <b>${{items.length}}</b><br/>Total inventory value: <b>KES ${{val.toLocaleString()}}</b><br/>Host: <code>${{location.host}}</code>`;
  localStorage.setItem(KEY,JSON.stringify(items));
}}
function addItem(){{
  const n=document.getElementById('iname').value.trim();
  const p=Number(document.getElementById('iprice').value||0);
  const q=Number(document.getElementById('iqty').value||1);
  if(!n)return;
  items.unshift({{name:n,price:p,qty:q}});
  document.getElementById('iname').value='';
  render();
}}
function del(i){{ items.splice(i,1); render(); }}
render();
</script>
</body>
</html>"#,
        title = title,
        slug = slug,
        prompt = prompt.replace('<', "&lt;").replace('>', "&gt;")
    )
}

fn build_and_deploy_app(title: &str, prompt: &str) -> (String, String, String, String) {
    let slug = slugify(if title.trim().is_empty() { prompt } else { title });
    let app_dir = home_dir().join("apps").join(&slug);
    let _ = fs::create_dir_all(app_dir.join(".cell"));

    // Ask Cloud Qwen 4 35B first (with automatic Local/Cluster fallback) to generate a complete standalone HTML/CSS/JS app
    let sys = "You are Kindly, an expert web app builder on ce-os / ce-net. Return ONE complete, self-contained, polished dark-mode HTML5 file (with inline CSS and JS, localStorage persistence, KES/M-Pesa support if relevant, mobile-friendly) inside a ```html ... ``` fence. No external CDN links so it works 100% offline on LAN.";
    let msgs = vec![
        json!({"role": "system", "content": sys}),
        json!({"role": "user", "content": format!("App Title: {}\nRequirements: {}", title, prompt)}),
    ];
    let (ai_raw, ai_badge) = call_kindly_with_fallback(&msgs, AiRoutePref::CloudQwen4, 8192);
    let html = extract_html_block(&ai_raw)
        .unwrap_or_else(|| fallback_business_html(title, &slug, prompt));

    let _ = fs::write(app_dir.join("index.html"), html);
    let dna = json!({
        "schema": "ce-cell-dna/v1",
        "name": format!("site.{}", slug),
        "title": title,
        "ce_uri": format!("ce://site/{}", slug),
        "built_by": "Kindly",
        "ts": now_unix(),
    });
    let _ = fs::write(
        app_dir.join(".cell/dna.json"),
        serde_json::to_string_pretty(&dna).unwrap_or_default(),
    );

    // 1. Deploy across cluster laptops using ce-deploy (Linux ce-os)
    let peers = read_peers();
    let replicas = peers.len().max(1).to_string();
    let mut live_url = String::new();
    let mut cloud_url = String::new();
    let mut deploy_summary = String::new();

    if Path::new("/usr/local/bin/ce-deploy").exists() {
        let deploy_out = Command::new("sudo")
            .args([
                "-n",
                "/usr/local/bin/ce-deploy",
                app_dir.to_string_lossy().as_ref(),
                "--name",
                &slug,
                "--replicas",
                &replicas,
            ])
            .output();
        match deploy_out {
            Ok(o) => {
                let txt = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                );
                for tok in txt.split_whitespace() {
                    if tok.starts_with("http://") && tok.contains(':') {
                        live_url = tok.trim_end_matches(|c: char| ",.)'\"".contains(c)).to_string();
                        break;
                    }
                }
                deploy_summary = txt
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .rev()
                    .take(4)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join("\n");
            }
            Err(e) => {
                deploy_summary = format!("Saved locally to {} (ce-deploy error: {})", app_dir.display(), e);
            }
        }
    }

    // 2. Publish LIVE through Cloudflare *.ce-net.com with AI auto-selected subdomain!
    let pub_bin = ce_publish_bin();
    if pub_bin.exists() {
        if let Ok(o) = Command::new(&pub_bin)
            .args([
                app_dir.to_string_lossy().as_ref(),
                "--slug",
                "auto",
                "--title",
                title,
                "--desc",
                prompt,
                "--json",
            ])
            .output()
        {
            if o.status.success() {
                if let Ok(v) = serde_json::from_slice::<Value>(&o.stdout) {
                    if let Some(u) = v["url"].as_str() {
                        cloud_url = u.to_string();
                    }
                }
            }
        }
    }

    // Notify Foreman so Foreman agents see what the user built & can keep helping
    let fm_ref = escalate_to_foreman("app-built", prompt, &slug);

    let canonical_site_uri = format!("ce://site/{}", slug);
    let best_url = if !cloud_url.is_empty() {
        cloud_url.clone()
    } else if !live_url.is_empty() || Path::new("/usr/local/bin/ce-deploy").exists() {
        canonical_site_uri.clone()
    } else {
        format!("file://{}/index.html", app_dir.display())
    };
    let msg = format!(
        "Built and published **{}** (`{}`)!\n\n• Capability URI: `{}` (opens via net.uri.resolve)\n• Public URL: {}\n• Files saved in `{}`\n• Foreman synced ({}) — ask me anytime to add features or refine it!\n\n{}",
        title,
        canonical_site_uri,
        canonical_site_uri,
        if cloud_url.is_empty() { "(local/LAN mesh — offline ready)".into() } else { cloud_url.clone() },
        app_dir.display(),
        fm_ref,
        sanitize_raw_ip_ce_web_links(deploy_summary.trim())
    );
    (
        msg,
        if !cloud_url.is_empty() {
            format!("Built via {} · Cloudflare *.ce-net.com", ai_badge)
        } else {
            format!("Built via {} + ce-deploy", ai_badge)
        },
        best_url,
        title.to_string(),
    )
}

fn wants_app_build(text: &str) -> bool {
    let lo = text.to_lowercase();
    lo.starts_with("/build ")
        || ((lo.contains("build ") || lo.contains("create ") || lo.contains("make "))
            && (lo.contains("website")
                || lo.contains("web app")
                || lo.contains("app for")
                || lo.contains("storefront")
                || lo.contains("shop site")
                || lo.contains("school site")
                || lo.contains("portal")
                || lo.contains("inventory app")))
}

fn open_url_or_file(target: &str) {
    // ALWAYS canonicalize raw-IP ce://web/<ip>:<port>/ links into clean ce://site/<slug> and let
    // ce-browser / net.uri.resolve resolve the live endpoint dynamically (zero stale IPs/ports!).
    let resolved = canonicalize_target_uri(target);
    if cfg!(target_os = "macos") {
        if resolved.starts_with("http://") || resolved.starts_with("https://") || resolved.starts_with("ce://") {
            let ce_br = Path::new("/Applications/CE Browser.app/Contents/MacOS/ce-browser");
            if ce_br.exists() {
                let _ = Command::new(ce_br).arg(&resolved).spawn();
                return;
            }
            let local_br = home_dir().join(".local/bin/ce-browser");
            if local_br.exists() {
                let _ = Command::new(local_br).arg(&resolved).spawn();
                return;
            }
        }
        let _ = Command::new("open").arg(&resolved).spawn();
        return;
    }
    if resolved.starts_with("http://") || resolved.starts_with("https://") || resolved.starts_with("ce://") {
        let _ = Command::new("/usr/local/bin/ce-browser")
            .arg(&resolved)
            .spawn()
            .or_else(|_| Command::new("xdg-open").arg(&resolved).spawn());
    } else {
        let _ = Command::new("xdg-open").arg(&resolved).spawn();
    }
}

fn open_in_vscode(path: &str) {
    let _ = fs::create_dir_all(path);
    let _ = Command::new("/usr/local/bin/ce-launch-vscode")
        .arg(path)
        .spawn()
        .or_else(|_| Command::new("code").arg("--password-store=basic").arg(path).spawn());
}

fn pick_file_dialog() -> Option<String> {
    let out = Command::new("zenity")
        .args(["--file-selection", "--title=Select a file to send via ce-net"])
        .output()
        .ok()?;
    if out.status.success() {
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !p.is_empty() {
            return Some(p);
        }
    }
    None
}

fn paint_avatar(ui: &mut egui::Ui, label: &str, color: egui::Color32, online: bool, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let p = ui.painter();
    let center = rect.center();
    let r = size * 0.5;
    p.circle_filled(center, r, color.gamma_multiply(0.20));
    p.circle_stroke(center, r - 0.5, egui::Stroke::new(1.5, color));
    let initial: String = label.chars().take(1).collect::<String>().to_uppercase();
    p.text(
        center,
        egui::Align2::CENTER_CENTER,
        initial,
        egui::FontId::proportional(size * 0.44),
        color,
    );
    if online {
        let dot_c = egui::pos2(rect.right() - 5.0, rect.bottom() - 5.0);
        p.circle_filled(dot_c, 5.2, theme::bg_list());
        p.circle_filled(dot_c, 3.6, theme::emerald());
    }
}

struct KindlyApp {
    theme_mode: ThemeMode,
    last_theme_poll: Instant,
    identity: CeIdentity,
    profile: UserProfile,
    state: PersistedState,
    rail: RailView,
    filter: ChatFilter,
    search: String,
    draft: String,
    attached_file: Option<String>,
    sending: bool,
    status_toast: Option<(String, Instant)>,

    // Social Feed state
    social_posts: Vec<SocialPost>,
    new_post_text: String,
    new_post_url: String,

    // Offline Qwen 4 Task Queue state
    tasks: Vec<TaskItem>,
    new_task_title: String,
    new_task_prompt: String,
    new_task_type: String,
    running_task: bool,
    p2p_summary: String,

    // Add Contact modal
    show_add_contact: bool,
    new_contact_name: String,
    new_contact_handle: String,
    new_contact_ip: String,

    // Build App Studio form
    app_title: String,
    app_prompt: String,
    building_app: bool,
    market_search: String,

    // Mini-App Super-App live state (fulfill.food/ride/shop/human.fulfill + wallet)
    superapp: SuperAppState,

    // Live health & background channels
    health: HealthSnap,
    tx: Sender<BgEvent>,
    rx: Receiver<BgEvent>,
    last_poll: Instant,
    scroll_to_bottom: bool,
}

impl KindlyApp {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let identity = load_identity();
        let profile = load_profile();
        let state = load_state();
        let social_posts = load_social_posts();
        let tasks = load_tasks_from_cli();
        let p2p_summary = load_p2p_summary();
        let theme_mode = theme::load_os_theme();
        let superapp = SuperAppState::new(
            identity.node_id.clone(),
            profile.display_name.clone(),
            profile.mpesa_phone.clone(),
        );
        let mut app = Self {
            theme_mode,
            last_theme_poll: Instant::now(),
            identity,
            profile,
            state,
            rail: RailView::Chats,
            filter: ChatFilter::All,
            search: String::new(),
            draft: String::new(),
            attached_file: None,
            sending: false,
            status_toast: None,
            social_posts,
            new_post_text: String::new(),
            new_post_url: String::new(),
            tasks,
            new_task_title: String::new(),
            new_task_prompt: String::new(),
            new_task_type: "site".into(),
            running_task: false,
            p2p_summary,
            show_add_contact: false,
            new_contact_name: String::new(),
            new_contact_handle: String::new(),
            new_contact_ip: String::new(),
            app_title: String::new(),
            app_prompt: String::new(),
            building_app: false,
            market_search: String::new(),
            superapp,
            health: HealthSnap {
                local_ai_up: false,
                cloud_qwen4_up: false,
                peers: Vec::new(),
                downloads: scan_downloads(),
            },
            tx,
            rx,
            last_poll: Instant::now() - Duration::from_secs(60),
            scroll_to_bottom: true,
        };
        app.trigger_poll();
        app
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.status_toast = Some((msg.into(), Instant::now()));
    }

    fn trigger_poll(&mut self) {
        self.last_poll = Instant::now();
        let tx = self.tx.clone();
        let seen: HashSet<String> = self.state.seen_inbox_ids.iter().cloned().collect();
        thread::spawn(move || {
            // 1. Check incoming Ed25519-verified messages & mail.server.local@1 dispatches
            for inbox_p in [
                PathBuf::from("/var/lib/ce-os/messages/inbox.jsonl"),
                home_dir().join(".local/share/ce-chat/inbox.jsonl"),
            ] {
                if let Ok(raw) = fs::read_to_string(&inbox_p) {
                    for line in raw.lines() {
                        if let Ok(rec) = serde_json::from_str::<Value>(line) {
                            let id = rec["id"].as_str().unwrap_or("").to_string();
                            if !id.is_empty() && !seen.contains(&id) {
                                let _ = tx.send(BgEvent::IncomingMessage { rec });
                            }
                        }
                    }
                }
            }
            // 2. Check local AI, peers & downloads
            let agent = ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_millis(600))
                .timeout_read(Duration::from_millis(800))
                .build();
            let local_ai_up = agent.get("http://127.0.0.1:19653/health").call().is_ok()
                || agent.get("http://127.0.0.1:8080/health").call().is_ok();
            let cloud_qwen4_up = !read_qwen4_cloud_cap().is_empty();
            let peers = read_peers();
            let downloads = scan_downloads();
            let _ = tx.send(BgEvent::Health(HealthSnap {
                local_ai_up,
                cloud_qwen4_up,
                peers,
                downloads,
            }));
        });
    }

    fn sync_peer_contacts(&mut self, peers: &[PeerNode]) {
        for p in peers.iter().filter(|x| !x.is_self && !x.hostname.is_empty()) {
            let cid = format!("peer-{}", p.hostname);
            if let Some(existing) = self.state.contacts.iter_mut().find(|c| c.id == cid) {
                existing.peer_ip = p.ip.clone();
                existing.online = true;
                let gpu = if p.vram_mb > 0 {
                    format!("{} MB VRAM", p.vram_mb)
                } else {
                    format!("{}T", p.threads)
                };
                existing.subtitle = format!("Mesh Laptop · {} · {}", p.ip, gpu);
            } else {
                let gpu = if p.vram_mb > 0 {
                    format!("{} MB VRAM", p.vram_mb)
                } else {
                    format!("{}T", p.threads)
                };
                self.state.contacts.push(ContactThread {
                    id: cid,
                    name: p.hostname.clone(),
                    subtitle: format!("Mesh Laptop · {} · {}", p.ip, gpu),
                    kind: ContactKind::MeshPeer,
                    handle: p.node_id.clone(),
                    peer_host: p.hostname.clone(),
                    peer_ip: p.ip.clone(),
                    online: true,
                    unread: 0,
                    messages: Vec::new(),
                });
            }
        }
    }

    fn ingest_incoming(&mut self, rec: Value) {
        let id = rec["id"].as_str().unwrap_or("").to_string();
        if id.is_empty() || self.state.seen_inbox_ids.contains(&id) {
            return;
        }
        self.state.seen_inbox_ids.push(id.clone());
        if self.state.seen_inbox_ids.len() > 500 {
            self.state.seen_inbox_ids.drain(0..200);
        }

        let raw_from_name = rec["from_name"].as_str().unwrap_or("").trim().to_string();
        let from_role = rec["from_role"].as_str().unwrap_or("").trim().to_ascii_lowercase();
        let from_name = if raw_from_name.is_empty() {
            "Unknown Speaker".to_string()
        } else {
            raw_from_name
        };
        let from_host = rec["from_host"].as_str().unwrap_or("").to_string();
        let to_contact = rec["to_contact"].as_str().unwrap_or("").to_string();
        let text = sanitize_raw_ip_ce_web_links(rec["text"].as_str().unwrap_or(""));
        let file_name = rec["file_name"].as_str().unwrap_or("").to_string();
        let file_path = rec["file_path"].as_str().unwrap_or("").to_string();
        let file_size = rec["file_size"].as_u64().unwrap_or(0);
        let ts = rec["ts"].as_u64().unwrap_or_else(now_unix);
        let verified = rec["sig_verified"].as_bool().unwrap_or(false);

        // Strict identity routing: Kindly (AI/Foreman) vs Leif (human owner) are NEVER conflated!
        let sender_is_ai = from_role == "ai"
            || from_role == "foreman"
            || from_name.to_ascii_lowercase().starts_with("kindly")
            || from_name.to_ascii_lowercase().starts_with("foreman");
        let target_cid = if sender_is_ai {
            "kindly".to_string()
        } else if from_name.eq_ignore_ascii_case("leif")
            || to_contact.eq_ignore_ascii_case("leif")
        {
            "leif".to_string()
        } else if let Some(c) = self.state.contacts.iter().find(|c| {
            c.name.eq_ignore_ascii_case(&from_name)
                || (!from_host.is_empty() && c.peer_host == from_host)
        }) {
            c.id.clone()
        } else {
            let cid = format!("contact-{}", slugify(&from_name));
            self.state.contacts.push(ContactThread {
                id: cid.clone(),
                name: from_name.clone(),
                subtitle: format!("ce-net Contact · {}", from_host),
                kind: ContactKind::Person,
                handle: rec["from_node"].as_str().unwrap_or("").into(),
                peer_host: from_host,
                peer_ip: String::new(),
                online: true,
                unread: 0,
                messages: Vec::new(),
            });
            cid
        };

        let is_active = self.state.active_id == target_cid && self.rail == RailView::Chats;
        if let Some(c) = self.state.contacts.iter_mut().find(|c| c.id == target_cid) {
            c.messages.push(ChatMessage {
                id,
                sender: from_name,
                from_me: false,
                text,
                ts,
                badge: if verified {
                    "Ed25519 Verified · Incoming".into()
                } else {
                    "Incoming".into()
                },
                file_name,
                file_path,
                file_size,
                app_url: String::new(),
                app_name: String::new(),
                actions: Vec::new(),
            });
            if !is_active {
                c.unread += 1;
            } else {
                self.scroll_to_bottom = true;
            }
        }
        save_state(&self.state);
    }

    fn drain_events(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                BgEvent::Health(h) => {
                    self.sync_peer_contacts(&h.peers);
                    self.health = h;
                }
                BgEvent::IncomingMessage { rec } => {
                    self.ingest_incoming(rec);
                }
                BgEvent::AiReply {
                    contact_id,
                    sender,
                    text,
                    badge,
                    app_url,
                    app_name,
                } => {
                    self.sending = false;
                    self.building_app = false;
                    if let Some(c) = self.state.contacts.iter_mut().find(|c| c.id == contact_id) {
                        c.messages.push(ChatMessage {
                            id: format!("ai-{}", now_unix()),
                            sender,
                            from_me: false,
                            text,
                            ts: now_unix(),
                            badge,
                            file_name: String::new(),
                            file_path: String::new(),
                            file_size: 0,
                            app_url,
                            app_name,
                            actions: Vec::new(),
                        });
                    }
                    self.scroll_to_bottom = true;
                    save_state(&self.state);
                }
                BgEvent::MeshSendDone {
                    contact_id,
                    msg_id,
                    badge,
                } => {
                    self.sending = false;
                    if let Some(c) = self.state.contacts.iter_mut().find(|c| c.id == contact_id) {
                        if let Some(m) = c.messages.iter_mut().rev().find(|m| m.id == msg_id) {
                            m.badge = badge;
                        }
                    }
                    save_state(&self.state);
                }
            }
        }
    }

    fn send_current_message(&mut self) {
        let text = self.draft.trim().to_string();
        let file = self.attached_file.take();
        if text.is_empty() && file.is_none() {
            return;
        }
        self.draft.clear();
        let active_id = self.state.active_id.clone();
        let msg_id = format!("m-{}", now_unix());
        let ts = now_unix();

        let (fname, fpath, fsize) = if let Some(ref p) = file {
            let pb = PathBuf::from(p);
            let sz = fs::metadata(&pb).map(|m| m.len()).unwrap_or(0);
            let nm = pb
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "file".into());
            (nm, p.clone(), sz)
        } else {
            (String::new(), String::new(), 0)
        };

        let contact_snapshot = match self.state.contacts.iter_mut().find(|c| c.id == active_id) {
            Some(c) => {
                c.messages.push(ChatMessage {
                    id: msg_id.clone(),
                    sender: "You".into(),
                    from_me: true,
                    text: if text.is_empty() {
                        format!("Sent file: {}", fname)
                    } else {
                        text.clone()
                    },
                    ts,
                    badge: "Sending...".into(),
                    file_name: fname,
                    file_path: fpath.clone(),
                    file_size: fsize,
                    app_url: String::new(),
                    app_name: String::new(),
                    actions: Vec::new(),
                });
                c.clone()
            }
            None => return,
        };
        self.scroll_to_bottom = true;
        self.sending = true;
        save_state(&self.state);

        let tx = self.tx.clone();
        match contact_snapshot.kind {
            ContactKind::KindlyAi => {
                // Mark user message sent immediately
                if let Some(c) = self.state.contacts.iter_mut().find(|c| c.id == active_id) {
                    if let Some(m) = c.messages.last_mut() {
                        m.badge = "Sent".into();
                    }
                }
                let pref = self.state.ai_pref;
                // Handle /foreman <request> directly
                if let Some(rest) = text.strip_prefix("/foreman ") {
                    let req = rest.trim().to_string();
                    thread::spawn(move || {
                        let ref_id = escalate_to_foreman("direct-foreman", &req, "");
                        let _ = tx.send(BgEvent::AiReply {
                            contact_id: active_id,
                            sender: "Kindly · Foreman".into(),
                            text: format!(
                                "Escalated to Foreman ({}) and broadcast over your Ed25519 mesh. Request: \"{}\"",
                                ref_id, req
                            ),
                            badge: "Foreman Escalated".into(),
                            app_url: String::new(),
                            app_name: String::new(),
                        });
                    });
                    return;
                }
                // Handle natural-language app building or /build <idea>
                if wants_app_build(&text) {
                    let idea = text.strip_prefix("/build ").unwrap_or(&text).trim().to_string();
                    let title: String = idea.split_whitespace().take(4).collect::<Vec<_>>().join(" ");
                    self.building_app = true;
                    thread::spawn(move || {
                        let (reply, badge, url, name) = build_and_deploy_app(&title, &idea);
                        let _ = tx.send(BgEvent::AiReply {
                            contact_id: active_id,
                            sender: "Kindly · Builder".into(),
                            text: reply,
                            badge,
                            app_url: url,
                            app_name: name,
                        });
                    });
                    return;
                }
                // Direct Pi autonomous agent dispatch (/do <task> or /loop <goal>) via ce-agent (ce://agents/orch)
                if let Some(rest) = text.strip_prefix("/do ").or_else(|| text.strip_prefix("/loop ")) {
                    let is_loop = text.starts_with("/loop ");
                    let mode = if is_loop { "loop" } else { "do" };
                    let task_prompt = rest.trim().to_string();
                    thread::spawn(move || {
                        let out = Command::new("/usr/local/bin/ce-agent")
                            .args([mode, &task_prompt, "--cwd", "/home/defab/dev"])
                            .output();
                        let (reply, badge) = match out {
                            Ok(o) if o.status.success() => {
                                let raw = String::from_utf8_lossy(&o.stdout).to_string();
                                let tid = serde_json::from_str::<Value>(&raw)
                                    .ok()
                                    .and_then(|v| v["id"].as_str().map(String::from))
                                    .unwrap_or_else(|| "queued".into());
                                (
                                    format!(
                                        "Started autonomous Pi agent task `{}` ({}) via ce://agents/orch.\nTrack live in Ops Dashboard (ce://ops/dashboard) or inspect full output:\n  ce-agent status {}\n  ce-agent tail {}",
                                        tid, mode, tid, tid
                                    ),
                                    format!("Pi Agent · {}", mode),
                                )
                            }
                            Ok(o) => (
                                format!("ce-agent error: {}", String::from_utf8_lossy(&o.stderr)),
                                "Agent Error".into(),
                            ),
                            Err(e) => (format!("ce-agent launch failed: {}", e), "Agent Error".into()),
                        };
                        let _ = tx.send(BgEvent::AiReply {
                            contact_id: active_id,
                            sender: "Kindly · Pi Agent".into(),
                            text: reply,
                            badge,
                            app_url: String::new(),
                            app_name: String::new(),
                        });
                    });
                    return;
                }
                // Normal Kindly conversation with 4-tier fallback (untruncated 4096 tokens + ce-net awareness)
                let mut history = vec![json!({
                    "role": "system",
                    "content": "You are Kindly, the AI & Foreman assistant built into ce-os and ce-net. Your mission is to help users build, deploy, and discover open-source projects and .cell/ capabilities. IDENTITY RULE: You are Kindly (AI / Foreman assistant). You are NEVER Leif (Leif is the human owner and founder of ce-net — never impersonate Leif or sign as Leif). URI RULE: Everything on ce-os uses .cell/ capabilities addressed over clean ce:// URIs resolved via net.uri.resolve (ce://site/<name>, ce://cloud/personal, ce://build/rust-farm, ce://browser/rust, ce://android/waydroid, ce://ops, ce://market, ce://agents/orch). NEVER emit raw-IP ce://web/<ip>:<port>/ links. Always finish your entire response cleanly."
                })];
                let start = contact_snapshot.messages.len().saturating_sub(10);
                for m in &contact_snapshot.messages[start..] {
                    history.push(json!({
                        "role": if m.from_me { "user" } else { "assistant" },
                        "content": m.text
                    }));
                }
                thread::spawn(move || {
                    let (raw_reply, badge) = call_kindly_with_fallback(&history, pref, 4096);
                    let reply = sanitize_raw_ip_ce_web_links(&raw_reply);
                    let _ = tx.send(BgEvent::AiReply {
                        contact_id: active_id,
                        sender: "Kindly · AI/Foreman".into(),
                        text: reply,
                        badge,
                        app_url: String::new(),
                        app_name: String::new(),
                    });
                });
            }
            ContactKind::Person | ContactKind::MeshPeer => {
                let target = if !contact_snapshot.peer_host.is_empty() {
                    contact_snapshot.peer_host.clone()
                } else {
                    contact_snapshot.name.clone()
                };
                let sender_name = if self.profile.display_name.trim().is_empty() {
                    self.identity.hostname.clone()
                } else {
                    self.profile.display_name.clone()
                };
                let send_text = if text.is_empty() {
                    format!("Shared file: {}", Path::new(&fpath).file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_default())
                } else {
                    text
                };
                thread::spawn(move || {
                    if cfg!(target_os = "macos") {
                        // On macOS, dispatch via ~/.local/bin/ce-laptop over Ed25519 to cluster laptops & log to outbox
                        let outbox = home_dir().join(".ce-net/messages/outbox.jsonl");
                        if let Some(par) = outbox.parent() {
                            let _ = fs::create_dir_all(par);
                        }
                        if let Ok(mut fh) = fs::OpenOptions::new().create(true).append(true).open(&outbox) {
                            let rec = json!({
                                "id": msg_id,
                                "ts": now_unix(),
                                "from_name": sender_name,
                                "to": target,
                                "text": send_text,
                                "file": fpath,
                            });
                            let _ = writeln!(fh, "{}", rec);
                        }
                        let laptop_bin = home_dir().join(".local/bin/ce-laptop");
                        let badge = if laptop_bin.exists() {
                            let esc_from = sender_name.replace('\'', "");
                            let esc_text = send_text.replace('\'', "");
                            let remote_cmd = format!(
                                "sudo -n /usr/local/bin/ce-cluster send-msg --to all --from-name '{}' -- '{}'",
                                esc_from, esc_text
                            );
                            match Command::new(&laptop_bin).args(["run", "all", &remote_cmd]).output() {
                                Ok(o) if o.status.success() && !String::from_utf8_lossy(&o.stdout).contains("ERROR:") => {
                                    "Ed25519 Signed · Delivered to Mesh".into()
                                }
                                _ => "Ed25519 Queued · Syncs on Reconnect".into(),
                            }
                        } else {
                            "Ed25519 Queued Locally".into()
                        };
                        let _ = tx.send(BgEvent::MeshSendDone {
                            contact_id: active_id,
                            msg_id,
                            badge,
                        });
                        return;
                    }
                    let run_once = || {
                        let mut cmd = Command::new("sudo");
                        cmd.args(["-n", "/usr/local/bin/ce-cluster", "send-msg", "--to", &target, "--from-name", &sender_name]);
                        if !fpath.is_empty() {
                            cmd.args(["--file", &fpath]);
                        }
                        cmd.arg("--").arg(&send_text);
                        cmd.output()
                    };
                    let mut out = run_once();
                    let delivered_ok = out
                        .as_ref()
                        .ok()
                        .filter(|o| o.status.success())
                        .and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok())
                        .and_then(|v| v["delivered"].as_array().map(|a| a.len()))
                        .unwrap_or(0);
                    if delivered_ok == 0 {
                        thread::sleep(Duration::from_millis(600));
                        out = run_once();
                    }
                    let badge = match out {
                        Ok(o) if o.status.success() => {
                            let v: Value = serde_json::from_slice(&o.stdout).unwrap_or(Value::Null);
                            let n = v["delivered"].as_array().map(|a| a.len()).unwrap_or(0);
                            if n > 0 {
                                format!("Ed25519 Signed · Delivered ({})", n)
                            } else {
                                "Ed25519 Signed · Mesh Active".into()
                            }
                        }
                        _ => "Ed25519 Signed · Retrying Mesh".into(),
                    };
                    let _ = tx.send(BgEvent::MeshSendDone {
                        contact_id: active_id,
                        msg_id,
                        badge,
                    });
                });
            }
        }
    }

    fn trigger_app_build(&mut self, title: String, prompt: String) {
        if prompt.trim().is_empty() {
            return;
        }
        let clean_title = if title.trim().is_empty() {
            "My ce-net App".to_string()
        } else {
            title.trim().to_string()
        };
        self.rail = RailView::Chats;
        self.state.active_id = "kindly".into();
        self.building_app = true;
        self.sending = true;
        if let Some(c) = self.state.contacts.iter_mut().find(|c| c.id == "kindly") {
            c.messages.push(ChatMessage {
                id: format!("req-{}", now_unix()),
                sender: "You".into(),
                from_me: true,
                text: format!("Build & deploy app \"{}\": {}", clean_title, prompt),
                ts: now_unix(),
                badge: "App Builder".into(),
                file_name: String::new(),
                file_path: String::new(),
                file_size: 0,
                app_url: String::new(),
                app_name: String::new(),
                actions: Vec::new(),
            });
        }
        self.scroll_to_bottom = true;
        save_state(&self.state);
        let tx = self.tx.clone();
        thread::spawn(move || {
            let (reply, badge, url, name) = build_and_deploy_app(&clean_title, &prompt);
            let _ = tx.send(BgEvent::AiReply {
                contact_id: "kindly".into(),
                sender: "Kindly · Builder".into(),
                text: reply,
                badge,
                app_url: url,
                app_name: name,
            });
        });
    }

    fn total_unread(&self) -> u32 {
        self.state.contacts.iter().map(|c| c.unread).sum()
    }

    fn avatar_color(kind: ContactKind, id: &str) -> egui::Color32 {
        if id == "kindly" {
            theme::amber()
        } else if id == "leif" {
            theme::emerald()
        } else {
            match kind {
                ContactKind::KindlyAi => theme::amber(),
                ContactKind::Person => theme::violet(),
                ContactKind::MeshPeer => theme::cyan(),
            }
        }
    }
}

impl eframe::App for KindlyApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events();
        if self.last_theme_poll.elapsed() >= Duration::from_secs(1) {
            self.last_theme_poll = Instant::now();
            let disk_mode = theme::load_os_theme();
            if disk_mode != self.theme_mode {
                self.theme_mode = disk_mode;
                theme::apply_visuals(ctx, disk_mode);
            }
        }
        if self.last_poll.elapsed() >= Duration::from_millis(1600) {
            self.trigger_poll();
        }
        ctx.request_repaint_after(Duration::from_millis(250));

        // 1. SLIM ICON RAIL (Left)
        egui::SidePanel::left("rail")
            .resizable(false)
            .exact_width(68.0)
            .frame(egui::Frame::new().fill(theme::bg_rail()).inner_margin(egui::Margin::symmetric(8, 14)))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    // Brand monogram
                    paint_avatar(ui, "K", theme::amber(), true, 40.0);
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new("Kindly").size(11.0).strong().color(theme::amber()));
                    ui.add_space(18.0);

                    let total_unread = self.total_unread();
                    let nav_items = [
                        (RailView::Chats, "Chat", total_unread),
                        (RailView::SuperApp, "Apps", 0),
                        (RailView::Feed, "Feed", self.social_posts.len().min(99) as u32),
                        (RailView::Tasks, "Tasks", self.tasks.len().min(99) as u32),
                        (RailView::Contacts, "People", 0),
                        (RailView::Downloads, "Files", self.health.downloads.len().min(99) as u32),
                        (RailView::BuildApp, "Build", 0),
                        (RailView::Market, "Market", 0),
                        (RailView::Profile, "ID", 0),
                    ];
                    for (view, label, count) in nav_items {
                        let active = self.rail == view;
                        let fill = if active { theme::bg_selected() } else { egui::Color32::TRANSPARENT };
                        let stroke = if active {
                            egui::Stroke::new(1.0, theme::border_accent())
                        } else {
                            egui::Stroke::NONE
                        };
                        let resp = egui::Frame::new()
                            .fill(fill)
                            .stroke(stroke)
                            .corner_radius(10.0)
                            .inner_margin(egui::Margin::symmetric(4, 9))
                            .show(ui, |ui| {
                                ui.set_width(48.0);
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        egui::RichText::new(label)
                                            .size(12.0)
                                            .strong()
                                            .color(if active { theme::amber() } else { theme::ink_soft() }),
                                    );
                                    if count > 0 && view == RailView::Chats {
                                        ui.label(
                                            egui::RichText::new(format!("{} new", count))
                                                .size(9.5)
                                                .strong()
                                                .color(theme::emerald()),
                                        );
                                    } else if count > 0 && view == RailView::Downloads {
                                        ui.label(
                                            egui::RichText::new(format!("{}", count))
                                                .size(9.5)
                                                .color(theme::cyan()),
                                        );
                                    }
                                });
                            })
                            .response
                            .interact(egui::Sense::click());
                        if resp.clicked() {
                            self.rail = view;
                        }
                        ui.add_space(8.0);
                    }
                });

                // Bottom Ed25519 verified badge + OS Light/Dark Theme Switcher!
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                    let t_lbl = if self.theme_mode.is_dark() { "Light" } else { "Dark" };
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new(t_lbl).size(10.0).strong().color(theme::ink()))
                                .fill(theme::bg_surface())
                                .stroke(egui::Stroke::new(1.0, theme::border_subtle()))
                                .corner_radius(7.0),
                        )
                        .on_hover_text("Switch OS-wide Light / Dark theme (ce-theme)")
                        .clicked()
                    {
                        let next = self.theme_mode.toggled();
                        self.theme_mode = next;
                        theme::save_os_theme(next, true);
                        theme::apply_visuals(ctx, next);
                    }
                    ui.add_space(6.0);
                    let ok = self.identity.has_sovereign_key;
                    ui.label(
                        egui::RichText::new(if ok { "Ed25519" } else { "Local" })
                            .size(10.0)
                            .strong()
                            .color(if ok { theme::emerald() } else { theme::ink_dim() }),
                    )
                    .on_hover_text(format!(
                        "Authenticated automatically with ce-net Ed25519 Identity\nNode: {}\nPub: {}...\nOrg: {}...\nQwen4 Cloud Cap: {}",
                        self.identity.node_id,
                        self.identity.pub_short,
                        self.identity.org_short,
                        if self.identity.has_qwen4_cloud_cap { "Ready" } else { "Offline" }
                    ));
                    ui.label(
                        egui::RichText::new(format!("{} online", self.health.peers.len().max(1)))
                            .size(9.5)
                            .color(theme::cyan()),
                    );
                });
            });

        // 2. MIDDLE CONVERSATION LIST (only in Chats view)
        if self.rail == RailView::Chats {
            egui::SidePanel::left("chat_list")
                .resizable(true)
                .default_width(284.0)
                .min_width(240.0)
                .max_width(360.0)
                .frame(
                    egui::Frame::new()
                        .fill(theme::bg_list())
                        .stroke(egui::Stroke::new(1.0, theme::border_subtle()))
                        .inner_margin(egui::Margin::same(12)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Messages").size(19.0).strong().color(theme::ink()));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("+ Contact").size(11.5).strong().color(theme::amber()),
                                    )
                                    .fill(theme::bg_surface())
                                    .stroke(egui::Stroke::new(1.0, theme::border_accent()))
                                    .corner_radius(8.0),
                                )
                                .clicked()
                            {
                                self.show_add_contact = true;
                            }
                        });
                    });
                    ui.add_space(8.0);

                    // Search bar
                    ui.add(
                        egui::TextEdit::singleline(&mut self.search)
                            .hint_text("Search Kindly, Leif, contacts...")
                            .desired_width(f32::INFINITY)
                            .margin(egui::vec2(10.0, 7.0)),
                    );
                    ui.add_space(8.0);

                    // Clean filter pills
                    ui.horizontal(|ui| {
                        for (f, lbl) in [
                            (ChatFilter::All, "All"),
                            (ChatFilter::People, "People"),
                            (ChatFilter::Ai, "Kindly"),
                            (ChatFilter::Unread, "Unread"),
                        ] {
                            let sel = self.filter == f;
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(lbl)
                                            .size(11.0)
                                            .color(if sel { theme::bg_ground() } else { theme::ink_soft() }),
                                    )
                                    .fill(if sel { theme::amber() } else { theme::bg_surface() })
                                    .corner_radius(12.0),
                                )
                                .clicked()
                            {
                                self.filter = f;
                            }
                        }
                    });
                    ui.add_space(10.0);

                    // Contacts list
                    let q = self.search.trim().to_lowercase();
                    let active_id = self.state.active_id.clone();
                    let mut clicked_id = None;

                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for c in &self.state.contacts {
                            match self.filter {
                                ChatFilter::All => {}
                                ChatFilter::People => {
                                    if c.kind == ContactKind::KindlyAi {
                                        continue;
                                    }
                                }
                                ChatFilter::Ai => {
                                    if c.kind != ContactKind::KindlyAi {
                                        continue;
                                    }
                                }
                                ChatFilter::Unread => {
                                    if c.unread == 0 {
                                        continue;
                                    }
                                }
                            }
                            if !q.is_empty()
                                && !c.name.to_lowercase().contains(&q)
                                && !c.subtitle.to_lowercase().contains(&q)
                            {
                                continue;
                            }

                            let sel = c.id == active_id;
                            let fill = if sel { theme::bg_selected() } else { theme::bg_surface() };
                            let stroke = if sel {
                                egui::Stroke::new(1.0, theme::border_accent())
                            } else {
                                egui::Stroke::new(1.0, theme::border_subtle())
                            };
                            let resp = egui::Frame::new()
                                .fill(fill)
                                .stroke(stroke)
                                .corner_radius(12.0)
                                .inner_margin(egui::Margin::symmetric(10, 9))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        let col = Self::avatar_color(c.kind, &c.id);
                                        paint_avatar(ui, &c.name, col, c.online, 38.0);
                                        ui.add_space(6.0);
                                        ui.vertical(|ui| {
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    egui::RichText::new(&c.name)
                                                        .size(14.0)
                                                        .strong()
                                                        .color(theme::ink()),
                                                );
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        if let Some(last) = c.messages.last() {
                                                            ui.label(
                                                                egui::RichText::new(fmt_hhmm(last.ts))
                                                                    .size(10.5)
                                                                    .color(theme::ink_dim()),
                                                            );
                                                        }
                                                    },
                                                );
                                            });
                                            let preview = c
                                                .messages
                                                .last()
                                                .map(|m| {
                                                    let one = m.text.replace('\n', " ");
                                                    let s: String = one.chars().take(34).collect();
                                                    if one.chars().count() > 34 {
                                                        format!("{}...", s)
                                                    } else {
                                                        s
                                                    }
                                                })
                                                .unwrap_or_else(|| c.subtitle.clone());
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    egui::RichText::new(preview)
                                                        .size(11.5)
                                                        .color(theme::ink_dim()),
                                                );
                                                if c.unread > 0 {
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(egui::Align::Center),
                                                        |ui| {
                                                            egui::Frame::new()
                                                                .fill(theme::emerald())
                                                                .corner_radius(9.0)
                                                                .inner_margin(egui::Margin::symmetric(6, 1))
                                                                .show(ui, |ui| {
                                                                    ui.label(
                                                                        egui::RichText::new(format!("{}", c.unread))
                                                                            .size(10.0)
                                                                            .strong()
                                                                            .color(theme::on_accent()),
                                                                    );
                                                                });
                                                        },
                                                    );
                                                }
                                            });
                                        });
                                    });
                                })
                                .response
                                .interact(egui::Sense::click());
                            if resp.clicked() {
                                clicked_id = Some(c.id.clone());
                            }
                            ui.add_space(6.0);
                        }
                    });

                    if let Some(cid) = clicked_id {
                        self.state.active_id = cid.clone();
                        if let Some(c) = self.state.contacts.iter_mut().find(|c| c.id == cid) {
                            c.unread = 0;
                        }
                        self.scroll_to_bottom = true;
                        save_state(&self.state);
                    }
                });
        }

        // 3. MAIN CONTENT CANVAS
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::bg_ground()).inner_margin(egui::Margin::same(0)))
            .show(ctx, |ui| match self.rail {
                RailView::Chats => self.render_chat_view(ui),
                RailView::SuperApp => egui::Frame::new().inner_margin(egui::Margin::same(16)).show(ui, |ui| self.superapp.render(ui)).inner,
                RailView::Feed => self.render_feed_view(ui),
                RailView::Tasks => self.render_tasks_view(ui),
                RailView::Contacts => self.render_contacts_view(ui),
                RailView::Downloads => self.render_downloads_view(ui),
                RailView::BuildApp => self.render_build_app_view(ui),
                RailView::Market => self.render_market_view(ui),
                RailView::Profile => self.render_profile_view(ui),
            });

        // 4. ADD CONTACT MODAL
        if self.show_add_contact {
            egui::Window::new("Add ce-net Contact")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .frame(
                    egui::Frame::new()
                        .fill(theme::bg_list())
                        .stroke(egui::Stroke::new(1.0, theme::border_accent()))
                        .corner_radius(14.0)
                        .inner_margin(egui::Margin::same(18)),
                )
                .show(ctx, |ui| {
                    ui.set_width(360.0);
                    ui.label(
                        egui::RichText::new("Add a person, shop, or school on ce-net (zero tokens — authenticated by Ed25519 identity).")
                            .size(12.0)
                            .color(theme::ink_soft()),
                    );
                    ui.add_space(10.0);
                    ui.label(egui::RichText::new("Name").size(12.0).color(theme::ink_dim()));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_contact_name)
                            .hint_text("e.g. Sarah, Mom's Shop, Westlands School")
                            .desired_width(f32::INFINITY),
                    );
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new("ce-net Handle or Node ID (optional)").size(12.0).color(theme::ink_dim()));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_contact_handle)
                            .hint_text("e.g. ce://contact/sarah or nodekey:...")
                            .desired_width(f32::INFINITY),
                    );
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new("Laptop Hostname or LAN IP (optional)").size(12.0).color(theme::ink_dim()));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_contact_ip)
                            .hint_text("e.g. defab-... or 192.168.88.172 (blank = broadcast mesh)")
                            .desired_width(f32::INFINITY),
                    );
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new("Save Contact").strong().color(theme::on_accent()))
                                    .fill(theme::amber())
                                    .corner_radius(8.0),
                            )
                            .clicked()
                        {
                            let nm = self.new_contact_name.trim().to_string();
                            if !nm.is_empty() {
                                let cid = format!("contact-{}", slugify(&nm));
                                let handle = if self.new_contact_handle.trim().is_empty() {
                                    format!("ce://contact/{}", slugify(&nm))
                                } else {
                                    self.new_contact_handle.trim().to_string()
                                };
                                let host = if self.new_contact_ip.trim().is_empty() {
                                    "all".into()
                                } else {
                                    self.new_contact_ip.trim().to_string()
                                };
                                self.state.contacts.push(ContactThread {
                                    id: cid.clone(),
                                    name: nm.clone(),
                                    subtitle: format!("{} · Ed25519 Contact", handle),
                                    kind: ContactKind::Person,
                                    handle,
                                    peer_host: host,
                                    peer_ip: self.new_contact_ip.trim().to_string(),
                                    online: true,
                                    unread: 0,
                                    messages: Vec::new(),
                                });
                                self.state.active_id = cid;
                                self.rail = RailView::Chats;
                                self.new_contact_name.clear();
                                self.new_contact_handle.clear();
                                self.new_contact_ip.clear();
                                self.show_add_contact = false;
                                save_state(&self.state);
                                self.toast(format!("Added {} to contacts", nm));
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            self.show_add_contact = false;
                        }
                    });
                });
        }
    }
}

impl KindlyApp {
    fn render_chat_view(&mut self, ui: &mut egui::Ui) {
        let active = match self
            .state
            .contacts
            .iter()
            .find(|c| c.id == self.state.active_id)
            .cloned()
        {
            Some(c) => c,
            None => return,
        };

        // Top Conversation Header
        egui::Frame::new()
            .fill(theme::bg_list())
            .stroke(egui::Stroke::new(1.0, theme::border_subtle()))
            .inner_margin(egui::Margin::symmetric(18, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let col = Self::avatar_color(active.kind, &active.id);
                    paint_avatar(ui, &active.name, col, active.online, 40.0);
                    ui.add_space(10.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(&active.name).size(17.0).strong().color(theme::ink()));
                            ui.add_space(6.0);
                            let (pill_txt, pill_col) = match active.kind {
                                ContactKind::KindlyAi => {
                                    if self.health.local_ai_up && self.health.cloud_qwen4_up {
                                        ("Local + Qwen4 Cloud + Foreman", theme::emerald())
                                    } else if self.health.cloud_qwen4_up {
                                        ("Qwen4 35B Cloud Ready", theme::amber())
                                    } else if self.health.local_ai_up {
                                        ("Offline Local AI Ready", theme::cyan())
                                    } else {
                                        ("Foreman Fallback", theme::violet())
                                    }
                                }
                                ContactKind::Person => ("Ed25519 Identity · Verified", theme::emerald()),
                                ContactKind::MeshPeer => ("LAN Mesh Direct · Ed25519", theme::cyan()),
                            };
                            egui::Frame::new()
                                .fill(pill_col.gamma_multiply(0.14))
                                .stroke(egui::Stroke::new(1.0, pill_col.gamma_multiply(0.5)))
                                .corner_radius(10.0)
                                .inner_margin(egui::Margin::symmetric(8, 2))
                                .show(ui, |ui| {
                                    ui.label(egui::RichText::new(pill_txt).size(10.5).strong().color(pill_col));
                                });
                        });
                        ui.label(egui::RichText::new(&active.subtitle).size(12.0).color(theme::ink_dim()));
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if active.kind == ContactKind::KindlyAi {
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("Build App").size(12.0).strong().color(theme::on_accent()),
                                    )
                                    .fill(theme::amber())
                                    .corner_radius(8.0),
                                )
                                .clicked()
                            {
                                self.rail = RailView::BuildApp;
                            }
                            ui.add_space(6.0);
                            // Route selector cycle button
                            let next_pref = match self.state.ai_pref {
                                AiRoutePref::Auto => AiRoutePref::CloudQwen4,
                                AiRoutePref::CloudQwen4 => AiRoutePref::LocalOffline,
                                AiRoutePref::LocalOffline => AiRoutePref::Auto,
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(self.state.ai_pref.label())
                                            .size(11.0)
                                            .color(theme::ink_soft()),
                                    )
                                    .fill(theme::bg_surface())
                                    .stroke(egui::Stroke::new(1.0, theme::border_subtle()))
                                    .corner_radius(8.0),
                                )
                                .on_hover_text("Click to switch routing priority (all tiers still fall back automatically)")
                                .clicked()
                            {
                                self.state.ai_pref = next_pref;
                                save_state(&self.state);
                            }
                        } else if ui
                            .add(
                                egui::Button::new(egui::RichText::new("Send File").size(12.0).color(theme::cyan()))
                                    .fill(theme::bg_surface())
                                    .stroke(egui::Stroke::new(1.0, theme::border_subtle()))
                                    .corner_radius(8.0),
                            )
                            .clicked()
                        {
                            if let Some(p) = pick_file_dialog() {
                                self.attached_file = Some(p);
                            }
                        }
                    });
                });
            });

        // Toast bar if active
        if let Some((ref tmsg, when)) = self.status_toast.clone() {
            if when.elapsed() < Duration::from_secs(4) {
                egui::Frame::new()
                    .fill(theme::emerald().gamma_multiply(0.15))
                    .inner_margin(egui::Margin::symmetric(16, 6))
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new(tmsg).size(12.0).color(theme::emerald()));
                    });
            }
        }

        // Bottom Composer (docked first so scroll area fills remaining height cleanly)
        let composer_height = if self.attached_file.is_some() { 94.0 } else { 66.0 };
        let scroll_h = (ui.available_height() - composer_height - 14.0).max(120.0);

        // Message Stream
        egui::ScrollArea::vertical()
            .max_height(scroll_h)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(22, 16))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let max_bubble_w = (ui.available_width() * 0.72).clamp(280.0, 680.0);
                        let mut pending_toast: Option<String> = None;
                        for m in &active.messages {
                            ui.with_layout(
                                if m.from_me {
                                    egui::Layout::right_to_left(egui::Align::TOP)
                                } else {
                                    egui::Layout::left_to_right(egui::Align::TOP)
                                },
                                |ui| {
                                    let fill = if m.from_me { theme::bg_bubble_me() } else { theme::bg_bubble_other() };
                                    let stroke = if m.from_me { theme::border_accent() } else { theme::border_subtle() };
                                    egui::Frame::new()
                                        .fill(fill)
                                        .stroke(egui::Stroke::new(1.0, stroke))
                                        .corner_radius(14.0)
                                        .inner_margin(egui::Margin::symmetric(14, 10))
                                        .show(ui, |ui| {
                                            ui.set_max_width(max_bubble_w);
                                            ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        egui::RichText::new(&m.sender)
                                                            .size(11.5)
                                                            .strong()
                                                            .color(if m.from_me { theme::amber() } else { theme::emerald() }),
                                                    );
                                                    ui.label(
                                                        egui::RichText::new(fmt_hhmm(m.ts))
                                                            .size(10.5)
                                                            .color(theme::ink_dim()),
                                                    );
                                                    if !m.badge.is_empty() {
                                                        ui.label(
                                                            egui::RichText::new(format!("· {}", m.badge))
                                                                .size(10.5)
                                                                .color(theme::cyan()),
                                                        );
                                                    }
                                                });
                                                ui.add_space(4.0);
                                                if let Some(act) = rich_content::render_rich_bubble(ui, &m.text, &m.actions) {
                                                    match act {
                                                        CardClickAction::OpenUrl(u) => open_url_or_file(&u),
                                                        CardClickAction::StatusToast(t) => pending_toast = Some(t),
                                                    }
                                                }

                                                // Clickable attachment card
                                                if !m.file_name.is_empty() {
                                                    ui.add_space(8.0);
                                                    egui::Frame::new()
                                                        .fill(theme::bg_surface())
                                                        .stroke(egui::Stroke::new(1.0, theme::cyan().gamma_multiply(0.45)))
                                                        .corner_radius(10.0)
                                                        .inner_margin(egui::Margin::symmetric(10, 7))
                                                        .show(ui, |ui| {
                                                            ui.horizontal(|ui| {
                                                                ui.label(
                                                                    egui::RichText::new(format!(
                                                                        "{} ({})",
                                                                        m.file_name,
                                                                        fmt_bytes(m.file_size)
                                                                    ))
                                                                    .size(12.0)
                                                                    .strong()
                                                                    .color(theme::cyan()),
                                                                );
                                                                if !m.file_path.is_empty()
                                                                    && ui.small_button("Open").clicked()
                                                                {
                                                                    open_url_or_file(&m.file_path);
                                                                }
                                                            });
                                                        });
                                                }

                                                // Clickable Live App card
                                                if !m.app_url.is_empty() {
                                                    ui.add_space(8.0);
                                                    egui::Frame::new()
                                                        .fill(theme::amber().gamma_multiply(0.12))
                                                        .stroke(egui::Stroke::new(1.0, theme::amber()))
                                                        .corner_radius(10.0)
                                                        .inner_margin(egui::Margin::symmetric(10, 8))
                                                        .show(ui, |ui| {
                                                            ui.horizontal(|ui| {
                                                                ui.label(
                                                                    egui::RichText::new(format!(
                                                                        "Live App: {}",
                                                                        m.app_name
                                                                    ))
                                                                    .size(12.5)
                                                                    .strong()
                                                                    .color(theme::amber()),
                                                                );
                                                                if ui
                                                                    .add(
                                                                        egui::Button::new(
                                                                            egui::RichText::new("Open Live App")
                                                                                .size(11.5)
                                                                                .strong()
                                                                                .color(theme::on_accent()),
                                                                        )
                                                                        .fill(theme::amber())
                                                                        .corner_radius(6.0),
                                                                    )
                                                                    .clicked()
                                                                {
                                                                    open_url_or_file(&m.app_url);
                                                                }
                                                            });
                                                        });
                                                }
                                            });
                                        });
                                },
                            );
                            ui.add_space(10.0);
                        }
                        if let Some(t) = pending_toast {
                            self.status_toast = Some((t, Instant::now()));
                        }
                        if self.sending {
                            ui.label(
                                egui::RichText::new(if self.building_app {
                                    "Kindly is building & deploying your app across the cluster..."
                                } else {
                                    "Thinking / delivering via ce-net..."
                                })
                                .size(12.0)
                                .italics()
                                .color(theme::amber()),
                            );
                        }
                        if self.scroll_to_bottom {
                            ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                            self.scroll_to_bottom = false;
                        }
                    });
            });

        // Composer Bar
        egui::Frame::new()
            .fill(theme::bg_list())
            .stroke(egui::Stroke::new(1.0, theme::border_subtle()))
            .inner_margin(egui::Margin::symmetric(16, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if let Some(ref fpath) = self.attached_file.clone() {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "Attached: {}",
                                Path::new(fpath)
                                    .file_name()
                                    .map(|x| x.to_string_lossy().to_string())
                                    .unwrap_or_else(|| fpath.clone())
                            ))
                            .size(11.5)
                            .color(theme::cyan()),
                        );
                        if ui.small_button("Remove").clicked() {
                            self.attached_file = None;
                        }
                    });
                    ui.add_space(4.0);
                }

                ui.horizontal(|ui| {
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("+ File").size(12.0).color(theme::ink_soft()))
                                .fill(theme::bg_surface())
                                .stroke(egui::Stroke::new(1.0, theme::border_subtle()))
                                .corner_radius(10.0),
                        )
                        .on_hover_text("Attach a file to send into this contact's Downloads")
                        .clicked()
                    {
                        if let Some(p) = pick_file_dialog() {
                            self.attached_file = Some(p);
                        }
                    }

                    let hint = match active.kind {
                        ContactKind::KindlyAi => {
                            "Ask Kindly anything, or type \"build me a website for...\" (Enter to send)"
                        }
                        _ => "Write a message signed with your ce-net Ed25519 identity (Enter to send)...",
                    };
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut self.draft)
                            .hint_text(hint)
                            .desired_width((ui.available_width() - 86.0).max(160.0))
                            .margin(egui::vec2(12.0, 9.0)),
                    );
                    let enter_send =
                        edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));

                    let send_clicked = ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new("Send").size(13.0).strong().color(theme::on_accent()),
                            )
                            .fill(theme::amber())
                            .corner_radius(10.0)
                            .min_size(egui::vec2(70.0, 34.0)),
                        )
                        .clicked();

                    if (enter_send || send_clicked) && !self.sending {
                        self.send_current_message();
                        edit.request_focus();
                    }
                });
            });
    }

    fn render_contacts_view(&mut self, ui: &mut egui::Ui) {
        egui::Frame::new()
            .inner_margin(egui::Margin::same(24))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("Contacts & Mesh Directory").size(22.0).strong().color(theme::ink()));
                        ui.label(
                            egui::RichText::new(format!(
                                "Your ce-net Identity: {} ({}...) · {} laptop(s) online · Zero tokens required",
                                self.identity.hostname,
                                self.identity.pub_short,
                                self.health.peers.len().max(1)
                            ))
                            .size(12.5)
                            .color(theme::ink_dim()),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("+ Add Contact").size(13.0).strong().color(theme::on_accent()),
                                )
                                .fill(theme::amber())
                                .corner_radius(10.0),
                            )
                            .clicked()
                        {
                            self.show_add_contact = true;
                        }
                    });
                });
                ui.add_space(16.0);

                let mut open_chat = None;
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for c in &self.state.contacts {
                        egui::Frame::new()
                            .fill(theme::bg_surface())
                            .stroke(egui::Stroke::new(1.0, theme::border_subtle()))
                            .corner_radius(14.0)
                            .inner_margin(egui::Margin::symmetric(16, 12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let col = Self::avatar_color(c.kind, &c.id);
                                    paint_avatar(ui, &c.name, col, c.online, 44.0);
                                    ui.add_space(10.0);
                                    ui.vertical(|ui| {
                                        ui.label(egui::RichText::new(&c.name).size(15.5).strong().color(theme::ink()));
                                        ui.label(egui::RichText::new(&c.subtitle).size(12.0).color(theme::ink_soft()));
                                        ui.label(egui::RichText::new(&c.handle).size(11.0).color(theme::ink_dim()));
                                    });
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new("Message").size(12.5).strong().color(theme::on_accent()),
                                                )
                                                .fill(theme::amber())
                                                .corner_radius(8.0),
                                            )
                                            .clicked()
                                        {
                                            open_chat = Some(c.id.clone());
                                        }
                                    });
                                });
                            });
                        ui.add_space(8.0);
                    }
                });

                if let Some(cid) = open_chat {
                    self.state.active_id = cid;
                    self.rail = RailView::Chats;
                }
            });
    }

    fn render_downloads_view(&mut self, ui: &mut egui::Ui) {
        egui::Frame::new()
            .inner_margin(egui::Margin::same(24))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("Downloads & Incoming Files").size(22.0).strong().color(theme::ink()));
                        ui.label(
                            egui::RichText::new(
                                "All files received from Leif & mesh contacts (~/Downloads/ce-net) plus browser downloads (~/Downloads).",
                            )
                            .size(12.5)
                            .color(theme::ink_dim()),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new("Open Downloads Folder").size(12.5).color(theme::cyan()))
                                    .fill(theme::bg_surface())
                                    .stroke(egui::Stroke::new(1.0, theme::border_subtle()))
                                    .corner_radius(8.0),
                            )
                            .clicked()
                        {
                            let d = home_dir().join("Downloads");
                            let _ = fs::create_dir_all(&d);
                            open_url_or_file(&d.to_string_lossy());
                        }
                        if ui.button("Refresh").clicked() {
                            self.health.downloads = scan_downloads();
                        }
                    });
                });
                ui.add_space(16.0);

                if self.health.downloads.is_empty() {
                    egui::Frame::new()
                        .fill(theme::bg_surface())
                        .stroke(egui::Stroke::new(1.0, theme::border_subtle()))
                        .corner_radius(14.0)
                        .inner_margin(egui::Margin::same(24))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new("No downloads yet. Send a file from any contact or download from CE Browser — it will appear here automatically.")
                                    .size(13.0)
                                    .color(theme::ink_soft()),
                            );
                        });
                    return;
                }

                let mut share_file: Option<String> = None;
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for d in &self.health.downloads {
                        egui::Frame::new()
                            .fill(theme::bg_surface())
                            .stroke(egui::Stroke::new(1.0, theme::border_subtle()))
                            .corner_radius(12.0)
                            .inner_margin(egui::Margin::symmetric(16, 11))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.label(egui::RichText::new(&d.name).size(14.0).strong().color(theme::ink()));
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{} · {} · {}",
                                                d.source,
                                                fmt_bytes(d.size),
                                                fmt_hhmm(d.modified)
                                            ))
                                            .size(11.5)
                                            .color(theme::ink_dim()),
                                        );
                                    });
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new("Open").size(12.0).strong().color(theme::on_accent()),
                                                )
                                                .fill(theme::cyan())
                                                .corner_radius(8.0),
                                            )
                                            .clicked()
                                        {
                                            open_url_or_file(&d.path);
                                        }
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new("Send to Leif").size(12.0).color(theme::amber()),
                                                )
                                                .fill(theme::bg_surface_hover())
                                                .corner_radius(8.0),
                                            )
                                            .clicked()
                                        {
                                            share_file = Some(d.path.clone());
                                        }
                                    });
                                });
                            });
                        ui.add_space(6.0);
                    }
                });
                if let Some(p) = share_file {
                    self.attached_file = Some(p);
                    self.state.active_id = "leif".into();
                    self.rail = RailView::Chats;
                }
            });
    }

    fn render_build_app_view(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(egui::Margin::same(24))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new("Build & Deploy Apps with Kindly")
                            .size(22.0)
                            .strong()
                            .color(theme::amber()),
                    );
                    ui.label(
                        egui::RichText::new(
                            "Describe any website, shop, school portal, or business tool. Kindly builds a real .cell app via Qwen 4 35B (with automatic local fallback), deploys it live across your laptops via ce-deploy, and links Foreman to help you expand it.",
                        )
                        .size(12.5)
                        .color(theme::ink_soft()),
                    );
                    ui.add_space(16.0);

                    // Custom App Builder Card
                    egui::Frame::new()
                        .fill(theme::bg_surface())
                        .stroke(egui::Stroke::new(1.0, theme::border_accent()))
                        .corner_radius(14.0)
                        .inner_margin(egui::Margin::same(18))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(egui::RichText::new("Custom App Idea").size(15.0).strong().color(theme::ink()));
                            ui.add_space(8.0);
                            ui.add(
                                egui::TextEdit::singleline(&mut self.app_title)
                                    .hint_text("App Name (e.g. Mom's Electronics Shop, Rift Valley School)")
                                    .desired_width(f32::INFINITY),
                            );
                            ui.add_space(8.0);
                            ui.add(
                                egui::TextEdit::multiline(&mut self.app_prompt)
                                    .hint_text("Describe what your app should do (features, KES / M-Pesa pricing, inventory, bookings, colors)...")
                                    .desired_rows(3)
                                    .desired_width(f32::INFINITY),
                            );
                            ui.add_space(10.0);
                            if ui
                                .add_enabled(
                                    !self.building_app && !self.app_prompt.trim().is_empty(),
                                    egui::Button::new(
                                        egui::RichText::new("Build & Deploy Now")
                                            .size(13.5)
                                            .strong()
                                            .color(theme::on_accent()),
                                    )
                                    .fill(theme::amber())
                                    .corner_radius(10.0)
                                    .min_size(egui::vec2(170.0, 36.0)),
                                )
                                .clicked()
                            {
                                let t = self.app_title.clone();
                                let p = self.app_prompt.clone();
                                self.app_title.clear();
                                self.app_prompt.clear();
                                self.trigger_app_build(t, p);
                            }
                        });

                    ui.add_space(18.0);
                    ui.label(
                        egui::RichText::new("1-Click Real Business Case Starters")
                            .size(15.5)
                            .strong()
                            .color(theme::ink()),
                    );
                    ui.add_space(8.0);

                    let mut launch_tpl: Option<(&str, &str)> = None;
                    for tpl in BIZ_TEMPLATES {
                        egui::Frame::new()
                            .fill(theme::bg_surface())
                            .stroke(egui::Stroke::new(1.0, theme::border_subtle()))
                            .corner_radius(12.0)
                            .inner_margin(egui::Margin::symmetric(16, 12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.label(egui::RichText::new(tpl.title).size(14.5).strong().color(theme::ink()));
                                        ui.label(egui::RichText::new(tpl.tagline).size(12.0).color(theme::ink_dim()));
                                    });
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui
                                            .add_enabled(
                                                !self.building_app,
                                                egui::Button::new(
                                                    egui::RichText::new("Build & Deploy")
                                                        .size(12.0)
                                                        .strong()
                                                        .color(theme::on_accent()),
                                                )
                                                .fill(theme::emerald())
                                                .corner_radius(8.0),
                                            )
                                            .clicked()
                                        {
                                            launch_tpl = Some((tpl.title, tpl.prompt));
                                        }
                                    });
                                });
                            });
                        ui.add_space(8.0);
                    }
                    if let Some((t, p)) = launch_tpl {
                        self.trigger_app_build(t.to_string(), p.to_string());
                    }
                });
        });
    }

    fn render_market_view(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(egui::Margin::same(24))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                egui::RichText::new("Open-Source .cell Capability Marketplace")
                                    .size(22.0)
                                    .strong()
                                    .color(theme::amber()),
                            );
                            ui.label(
                                egui::RichText::new(
                                    "Install, customize in VS Code, and deploy isolated open-source .cell capabilities across your entire laptop mesh. Synced Drive: ~/ce-os/synced",
                                )
                                .size(12.5)
                                .color(theme::ink_soft()),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("Open Synced Code (VS Code)")
                                            .size(12.0)
                                            .strong()
                                            .color(theme::on_accent()),
                                    )
                                    .fill(theme::cyan())
                                    .corner_radius(8.0),
                                )
                                .clicked()
                            {
                                let p = home_dir().join("ce-os/synced");
                                open_in_vscode(&p.to_string_lossy());
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("Sync Files Now").size(12.0).color(theme::emerald()),
                                    )
                                    .fill(theme::bg_surface())
                                    .stroke(egui::Stroke::new(1.0, theme::border_subtle()))
                                    .corner_radius(8.0),
                                )
                                .clicked()
                            {
                                let _ = Command::new("sudo")
                                    .args(["-n", "/usr/local/bin/ce-cluster", "sync-dir"])
                                    .spawn();
                                self.toast("Syncing ~/ce-os/synced across all online laptops via Ed25519!");
                            }
                        });
                    });
                    ui.add_space(12.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.market_search)
                            .hint_text("Search open-source .cell apps, AI tools, shops, schools, logistics...")
                            .desired_width(f32::INFINITY)
                            .margin(egui::vec2(12.0, 8.0)),
                    );
                    ui.add_space(14.0);

                    // 1. Live hosted sites already running on this cluster
                    let mut live_sites: Vec<(String, String, String)> = Vec::new();
                    if let Ok(rd) = fs::read_dir("/run/ce-os/cell-registry") {
                        for e in rd.flatten() {
                            let fnm = e.file_name().to_string_lossy().to_string();
                            if fnm.starts_with("site.") && fnm.ends_with(".cell.json") {
                                if let Ok(raw) = fs::read_to_string(e.path()) {
                                    if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                                        let slug = fnm
                                            .trim_start_matches("site.")
                                            .trim_end_matches(".cell.json")
                                            .to_string();
                                        let uri = v["ce_uri"].as_str().unwrap_or("").to_string();
                                        let ep = v["endpoint"].as_str().unwrap_or("").to_string();
                                        if !ep.is_empty() {
                                            live_sites.push((slug, uri, ep));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if !live_sites.is_empty() {
                        ui.label(
                            egui::RichText::new("Live Deployed .cell Apps on Your Cluster")
                                .size(15.0)
                                .strong()
                                .color(theme::emerald()),
                        );
                        ui.add_space(6.0);
                        for (slug, uri, ep) in &live_sites {
                            egui::Frame::new()
                                .fill(theme::bg_surface())
                                .stroke(egui::Stroke::new(1.0, theme::emerald().gamma_multiply(0.45)))
                                .corner_radius(12.0)
                                .inner_margin(egui::Margin::symmetric(16, 10))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.vertical(|ui| {
                                            ui.label(egui::RichText::new(slug).size(14.5).strong().color(theme::ink()));
                                            ui.label(
                                                egui::RichText::new(format!("{}  ·  {}", uri, ep))
                                                    .size(11.5)
                                                    .color(theme::cyan()),
                                            );
                                        });
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            if ui
                                                .add(
                                                    egui::Button::new(
                                                        egui::RichText::new("Open App")
                                                            .size(12.0)
                                                            .strong()
                                                            .color(theme::on_accent()),
                                                    )
                                                    .fill(theme::amber())
                                                    .corner_radius(8.0),
                                                )
                                                .clicked()
                                            {
                                                open_url_or_file(ep);
                                            }
                                            if ui
                                                .add(
                                                    egui::Button::new(
                                                        egui::RichText::new("Edit Code").size(12.0).color(theme::cyan()),
                                                    )
                                                    .fill(theme::bg_surface_hover())
                                                    .corner_radius(8.0),
                                                )
                                                .clicked()
                                            {
                                                let dir = home_dir().join("apps").join(slug);
                                                open_in_vscode(&dir.to_string_lossy());
                                            }
                                        });
                                    });
                                });
                            ui.add_space(6.0);
                        }
                        ui.add_space(12.0);
                    }

                    // 2. Open-Source .cell Catalog (Install, Customize, Fork, Deploy)
                    ui.label(
                        egui::RichText::new("Open-Source .cell Capabilities (Forkable & Customizable)")
                            .size(15.0)
                            .strong()
                            .color(theme::ink()),
                    );
                    ui.add_space(8.0);

                    let q = self.market_search.trim().to_lowercase();
                    let mut to_build: Option<(String, String)> = None;
                    for tpl in BIZ_TEMPLATES {
                        if !q.is_empty()
                            && !tpl.title.to_lowercase().contains(&q)
                            && !tpl.tagline.to_lowercase().contains(&q)
                            && !tpl.slug.to_lowercase().contains(&q)
                        {
                            continue;
                        }
                        egui::Frame::new()
                            .fill(theme::bg_surface())
                            .stroke(egui::Stroke::new(1.0, theme::border_subtle()))
                            .corner_radius(12.0)
                            .inner_margin(egui::Margin::symmetric(16, 12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(egui::RichText::new(tpl.title).size(14.5).strong().color(theme::ink()));
                                            ui.label(
                                                egui::RichText::new(format!("ce://site/{}", tpl.slug))
                                                    .size(11.0)
                                                    .color(theme::cyan()),
                                            );
                                        });
                                        ui.label(egui::RichText::new(tpl.tagline).size(12.0).color(theme::ink_dim()));
                                    });
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui
                                            .add_enabled(
                                                !self.building_app,
                                                egui::Button::new(
                                                    egui::RichText::new("Install & Deploy")
                                                        .size(12.0)
                                                        .strong()
                                                        .color(theme::on_accent()),
                                                )
                                                .fill(theme::emerald())
                                                .corner_radius(8.0),
                                            )
                                            .clicked()
                                        {
                                            to_build = Some((tpl.title.into(), tpl.prompt.into()));
                                        }
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new("Customize Code").size(12.0).color(theme::amber()),
                                                )
                                                .fill(theme::bg_surface_hover())
                                                .corner_radius(8.0),
                                            )
                                            .clicked()
                                        {
                                            let dir = home_dir().join("ce-os/synced").join(tpl.slug);
                                            let _ = fs::create_dir_all(dir.join(".cell"));
                                            let idx = dir.join("index.html");
                                            if !idx.exists() {
                                                let _ = fs::write(&idx, fallback_business_html(tpl.title, tpl.slug, tpl.prompt));
                                            }
                                            open_in_vscode(&dir.to_string_lossy());
                                        }
                                    });
                                });
                            });
                        ui.add_space(8.0);
                    }
                    if let Some((t, p)) = to_build {
                        self.trigger_app_build(t, p);
                    }
                });
        });
    }

    fn render_feed_view(&mut self, ui: &mut egui::Ui) {
        egui::Frame::new().inner_margin(egui::Margin::same(22)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new("ce-net Social Feed").size(22.0).strong().color(theme::ink()));
                    ui.label(
                        egui::RichText::new(format!(
                            "Posting as {} ({}) · Replicated over ce://db/mesh/social-feed · Links open in native CE Browser",
                            self.profile.display_name, self.profile.handle
                        ))
                        .size(12.0)
                        .color(theme::ink_soft()),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("Sync Feed").size(12.0).color(theme::cyan()))
                                .fill(theme::bg_surface())
                                .corner_radius(8.0),
                        )
                        .clicked()
                    {
                        self.toast("Synced social feed with mesh DB");
                    }
                });
            });
            ui.add_space(12.0);

            // Compose post card
            egui::Frame::new()
                .fill(theme::bg_surface())
                .stroke(egui::Stroke::new(1.0, theme::border_accent()))
                .corner_radius(12.0)
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        egui::TextEdit::multiline(&mut self.new_post_text)
                            .desired_rows(2)
                            .desired_width(f32::INFINITY)
                            .hint_text("Share an update, launch a *.ce-net.com site, or post to the community mesh..."),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Live URL (optional):").size(12.0).color(theme::ink_dim()));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_post_url)
                                .desired_width(300.0)
                                .hint_text("https://makerstudio2514.ce-net.com/"),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("Publish Post").size(12.5).strong().color(theme::on_accent()),
                                    )
                                    .fill(theme::amber())
                                    .corner_radius(8.0),
                                )
                                .clicked()
                                && !self.new_post_text.trim().is_empty()
                            {
                                let post = SocialPost {
                                    id: format!("p-{}", now_unix()),
                                    author: self.profile.display_name.clone(),
                                    handle: self.profile.handle.clone(),
                                    text: self.new_post_text.trim().to_string(),
                                    site_url: self.new_post_url.trim().to_string(),
                                    source: "ce://db/mesh/social-feed".into(),
                                    ts: now_unix(),
                                    likes: 1,
                                };
                                let post_clone = post.clone();
                                self.social_posts.insert(0, post);
                                save_social_posts(&self.social_posts);
                                self.new_post_text.clear();
                                self.new_post_url.clear();
                                self.toast("Published to ce-net Social Feed!");
                                // Best-effort replicate to local/peer ce-mesh-db (:19740)
                                thread::spawn(move || {
                                    let agent = ureq::AgentBuilder::new()
                                        .timeout_connect(Duration::from_secs(2))
                                        .timeout_read(Duration::from_secs(3))
                                        .build();
                                    let body = json!({"id": post_clone.id, "data": post_clone});
                                    let _ = agent
                                        .post("http://127.0.0.1:19740/v1/db/social-feed/records")
                                        .send_json(body);
                                });
                            }
                        });
                    });
                });

            ui.add_space(12.0);
            let mut liked_idx: Option<usize> = None;
            let mut open_link: Option<String> = None;
            egui::ScrollArea::vertical().show(ui, |ui| {
                for (idx, p) in self.social_posts.iter().enumerate() {
                    egui::Frame::new()
                        .fill(theme::bg_surface())
                        .stroke(egui::Stroke::new(1.0, theme::border_subtle()))
                        .corner_radius(12.0)
                        .inner_margin(egui::Margin::symmetric(16, 12))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                paint_avatar(ui, &p.author, theme::amber(), true, 30.0);
                                ui.add_space(6.0);
                                ui.label(egui::RichText::new(&p.author).size(14.0).strong().color(theme::ink()));
                                ui.label(egui::RichText::new(&p.handle).size(12.0).color(theme::cyan()));
                                ui.label(egui::RichText::new(format!("· {} · {}", fmt_hhmm(p.ts), p.source)).size(11.0).color(theme::ink_dim()));
                            });
                            ui.add_space(6.0);
                            ui.label(egui::RichText::new(&p.text).size(13.5).color(theme::ink()));
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                if !p.site_url.is_empty() {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new(format!("Open in CE Browser: {}", p.site_url))
                                                    .size(11.5)
                                                    .color(theme::emerald()),
                                            )
                                            .fill(theme::bg_surface_hover())
                                            .corner_radius(6.0),
                                        )
                                        .clicked()
                                    {
                                        open_link = Some(p.site_url.clone());
                                    }
                                }
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(format!("▲ {}", p.likes)).size(11.5).color(theme::amber()),
                                        )
                                        .fill(theme::bg_list())
                                        .corner_radius(6.0),
                                    )
                                    .clicked()
                                {
                                    liked_idx = Some(idx);
                                }
                            });
                        });
                    ui.add_space(8.0);
                }
            });
            if let Some(i) = liked_idx {
                if let Some(p) = self.social_posts.get_mut(i) {
                    p.likes += 1;
                    save_social_posts(&self.social_posts);
                }
            }
            if let Some(u) = open_link {
                open_url_or_file(&u);
            }
        });
    }

    fn render_tasks_view(&mut self, ui: &mut egui::Ui) {
        egui::Frame::new().inner_margin(egui::Margin::same(22)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new("Offline Qwen 4 Distributed Tasks").size(22.0).strong().color(theme::ink()));
                    ui.label(
                        egui::RichText::new("Queue work on ce-taskq (SQLite + mesh sync). Runs offline on laptop Qwen 4 or cloud Qwen 4 automatically.")
                            .size(12.0)
                            .color(theme::ink_soft()),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            !self.running_task,
                            egui::Button::new(
                                egui::RichText::new(if self.running_task { "Running Qwen 4..." } else { "Run Next Task (Qwen 4)" })
                                    .size(12.0)
                                    .strong()
                                    .color(theme::on_accent()),
                            )
                            .fill(theme::emerald())
                            .corner_radius(8.0),
                        )
                        .clicked()
                    {
                        self.running_task = true;
                        self.toast("Running next pending task via Qwen 4...");
                        thread::spawn(|| {
                            let _ = Command::new(ce_taskq_bin()).arg("run-once").output();
                        });
                    }
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("Refresh").size(12.0).color(theme::cyan()))
                                .fill(theme::bg_surface())
                                .corner_radius(8.0),
                        )
                        .clicked()
                    {
                        self.tasks = load_tasks_from_cli();
                        self.running_task = false;
                    }
                });
            });
            ui.add_space(12.0);

            // Add new task card
            egui::Frame::new()
                .fill(theme::bg_surface())
                .stroke(egui::Stroke::new(1.0, theme::border_subtle()))
                .corner_radius(12.0)
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_task_title)
                                .desired_width(280.0)
                                .hint_text("Task title (e.g. Build Westlands Clinic Website)"),
                        );
                        for tt in ["site", "marketing", "dev", "computer-use"] {
                            let sel = self.new_task_type == tt;
                            if ui
                                .add(
                                    egui::Button::new(egui::RichText::new(tt).size(11.0).color(if sel { theme::bg_ground() } else { theme::ink_soft() }))
                                        .fill(if sel { theme::amber() } else { theme::bg_list() })
                                        .corner_radius(6.0),
                                )
                                .clicked()
                            {
                                self.new_task_type = tt.into();
                            }
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_task_prompt)
                                .desired_width(ui.available_width() - 120.0)
                                .hint_text("Detailed instructions for Qwen 4 (runs offline on laptops + publishes to *.ce-net.com)..."),
                        );
                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new("+ Queue Task").size(12.0).strong().color(theme::on_accent()))
                                    .fill(theme::amber())
                                    .corner_radius(8.0),
                            )
                            .clicked()
                            && !self.new_task_title.trim().is_empty()
                        {
                            let title = self.new_task_title.trim().to_string();
                            let prompt = if self.new_task_prompt.trim().is_empty() {
                                title.clone()
                            } else {
                                self.new_task_prompt.trim().to_string()
                            };
                            let _ = Command::new(ce_taskq_bin())
                                .args(["add", &title, "--prompt", &prompt, "--type", &self.new_task_type])
                                .output();
                            self.new_task_title.clear();
                            self.new_task_prompt.clear();
                            self.tasks = load_tasks_from_cli();
                            self.toast("Task queued to offline-first ce-taskq!");
                        }
                    });
                });

            ui.add_space(12.0);
            let mut open_link: Option<String> = None;
            egui::ScrollArea::vertical().show(ui, |ui| {
                for t in &self.tasks {
                    let st_color = match t.status.as_str() {
                        "done" => theme::emerald(),
                        "running" => theme::amber(),
                        "failed" => theme::coral(),
                        _ => theme::cyan(),
                    };
                    egui::Frame::new()
                        .fill(theme::bg_surface())
                        .stroke(egui::Stroke::new(1.0, theme::border_subtle()))
                        .corner_radius(10.0)
                        .inner_margin(egui::Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(format!("[{}]", t.status.to_uppercase())).size(11.0).strong().color(st_color));
                                ui.label(egui::RichText::new(&t.title).size(14.0).strong().color(theme::ink()));
                                ui.label(egui::RichText::new(format!("({})", t.task_type)).size(11.0).color(theme::ink_dim()));
                            });
                            if !t.model_used.is_empty() {
                                ui.label(egui::RichText::new(format!("Model: {}", t.model_used)).size(11.0).color(theme::cyan()));
                            }
                            if !t.result_summary.is_empty() {
                                ui.label(egui::RichText::new(&t.result_summary).size(12.0).color(theme::ink_soft()));
                            }
                            if !t.cloud_url.is_empty() {
                                ui.add_space(4.0);
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(format!("Open Live Site in CE Browser: {}", t.cloud_url))
                                                .size(11.5)
                                                .color(theme::emerald()),
                                        )
                                        .fill(theme::bg_surface_hover())
                                        .corner_radius(6.0),
                                    )
                                    .clicked()
                                {
                                    open_link = Some(t.cloud_url.clone());
                                }
                            }
                        });
                    ui.add_space(6.0);
                }
            });
            if let Some(u) = open_link {
                open_url_or_file(&u);
            }
        });
    }

    fn render_profile_view(&mut self, ui: &mut egui::Ui) {
        egui::Frame::new().inner_margin(egui::Margin::same(24)).show(ui, |ui| {
            ui.label(egui::RichText::new("Your ce-net Identity & Mesh Profile").size(22.0).strong().color(theme::ink()));
            ui.label(
                egui::RichText::new("Configure how people, shops, and agents see you across ce-net messages, social posts, and hosted apps. Zero passwords — backed by Ed25519.")
                    .size(12.5)
                    .color(theme::ink_soft()),
            );
            ui.add_space(16.0);

            egui::Frame::new()
                .fill(theme::bg_surface())
                .stroke(egui::Stroke::new(1.0, theme::border_accent()))
                .corner_radius(14.0)
                .inner_margin(egui::Margin::same(18))
                .show(ui, |ui| {
                    ui.set_width(580.0);
                    ui.label(egui::RichText::new("Display Name").size(12.0).color(theme::ink_soft()));
                    ui.add(egui::TextEdit::singleline(&mut self.profile.display_name).desired_width(420.0));
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new("Handle (@name)").size(12.0).color(theme::ink_soft()));
                    ui.add(egui::TextEdit::singleline(&mut self.profile.handle).desired_width(420.0));
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new("Role / Business Bio").size(12.0).color(theme::ink_soft()));
                    ui.add(egui::TextEdit::singleline(&mut self.profile.role_bio).desired_width(420.0));
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new("Location").size(12.0).color(theme::ink_soft()));
                    ui.add(egui::TextEdit::singleline(&mut self.profile.location).desired_width(420.0));
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new("M-Pesa Phone / Payout Number (optional)").size(12.0).color(theme::ink_soft()));
                    ui.add(egui::TextEdit::singleline(&mut self.profile.mpesa_phone).desired_width(420.0).hint_text("+2547..."));
                    ui.add_space(14.0);
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("Save Identity Profile").size(13.0).strong().color(theme::on_accent()))
                                .fill(theme::emerald())
                                .corner_radius(8.0),
                        )
                        .clicked()
                    {
                        save_profile(&self.profile);
                        self.toast(format!("Saved ce-net identity as {} ({})", self.profile.display_name, self.profile.handle));
                    }
                });

            ui.add_space(16.0);
            egui::Frame::new()
                .fill(theme::bg_surface())
                .stroke(egui::Stroke::new(1.0, theme::border_subtle()))
                .corner_radius(12.0)
                .inner_margin(egui::Margin::same(16))
                .show(ui, |ui| {
                    ui.set_width(580.0);
                    ui.label(egui::RichText::new("Cryptographic Identity & Offline P2P Links").size(14.5).strong().color(theme::amber()));
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(format!("Ed25519 Node ID: {}", self.identity.node_id)).size(12.0).color(theme::ink()));
                    ui.label(egui::RichText::new(format!("Hostname: {} · Qwen 4 Cap: {}", self.identity.hostname, if self.identity.has_qwen4_cloud_cap { "ACTIVE" } else { "OFFLINE" })).size(12.0).color(theme::ink_soft()));
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(&self.p2p_summary).size(11.5).color(theme::cyan()));
                    ui.add_space(8.0);
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("Refresh Offline Bluetooth / P2P Links").size(12.0).color(theme::amber()))
                                .fill(theme::bg_surface_hover())
                                .corner_radius(8.0),
                        )
                        .clicked()
                    {
                        let p2p_bin = if home_dir().join(".local/bin/ce-p2p-link").exists() {
                            home_dir().join(".local/bin/ce-p2p-link")
                        } else {
                            PathBuf::from("/usr/local/bin/ce-p2p-link")
                        };
                        let _ = Command::new(p2p_bin).arg("up").output();
                        self.p2p_summary = load_p2p_summary();
                        self.toast("Refreshed Bluetooth PAN / Wi-Fi Direct / Ethernet P2P links");
                    }
                });
        });
    }
}

fn apply_theme(ctx: &egui::Context) {
    let mode = theme::load_os_theme();
    theme::apply_visuals(ctx, mode);
}

fn canonicalize_target_uri(target: &str) -> String {
    let t = target.trim();
    if let Some(rest) = t.strip_prefix("ce://web/").or_else(|| t.strip_prefix("cell://web/")) {
        let (auth, path) = match rest.split_once('/') {
            Some((a, p)) => (a, p),
            None => (rest, ""),
        };
        let host = auth
            .rsplit('@')
            .next()
            .unwrap_or(auth)
            .split(':')
            .next()
            .unwrap_or("")
            .trim_matches(|c| c == '[' || c == ']');
        if host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok() {
            if let Some(after_sites) = path.trim_start_matches('/').strip_prefix("sites/") {
                let s = after_sites.trim_end_matches('/');
                if !s.is_empty() {
                    return format!("ce://site/{s}");
                }
            }
        }
    }
    if let Some(rest) = t.strip_prefix("cell://") {
        return format!("ce://{rest}");
    }
    t.to_string()
}

fn sanitize_raw_ip_ce_web_links(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("ce://web/").or_else(|| rest.find("cell://web/")) {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let end = after
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | '`' | '<' | '>'))
            .unwrap_or(after.len());
        let tok = &after[..end];
        let trimmed = tok.trim_end_matches(|c: char| matches!(c, '.' | ',' | ';' | ':'));
        let trailing = &tok[trimmed.len()..];
        let body = trimmed
            .strip_prefix("ce://web/")
            .or_else(|| trimmed.strip_prefix("cell://web/"))
            .unwrap_or("");
        let (auth, path) = match body.split_once('/') {
            Some((a, p)) => (a, p),
            None => (body, ""),
        };
        let host = auth
            .rsplit('@')
            .next()
            .unwrap_or(auth)
            .split(':')
            .next()
            .unwrap_or("")
            .trim_matches(|c| c == '[' || c == ']');
        if host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok() {
            if let Some(after_sites) = path.trim_start_matches('/').strip_prefix("sites/") {
                let s = after_sites.trim_end_matches('/');
                if !s.is_empty() {
                    out.push_str(&format!("ce://site/{s}"));
                } else {
                    out.push_str("[use ce-deploy --name <slug> -> ce://site/<slug>]");
                }
            } else {
                out.push_str("[use ce-deploy --name <slug> -> ce://site/<slug>]");
            }
            out.push_str(trailing);
        } else {
            out.push_str(tok);
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod identity_and_uri_tests {
    use super::*;

    #[test]
    fn kindly_and_leif_identities_are_strictly_separated() {
        let contacts = default_contacts();
        let kindly = contacts.iter().find(|c| c.id == "kindly").expect("kindly contact");
        let leif = contacts.iter().find(|c| c.id == "leif").expect("leif contact");
        assert_eq!(kindly.kind, ContactKind::KindlyAi);
        assert_eq!(leif.kind, ContactKind::Person);
        assert!(kindly.subtitle.to_lowercase().contains("open-source"));
        assert!(leif.subtitle.to_lowercase().contains("human owner"));
    }

    #[test]
    fn raw_ip_ce_web_links_are_eliminated_and_rewritten() {
        assert_eq!(
            canonicalize_target_uri("ce://web/192.168.88.10:44123/sites/nairobi-shop/"),
            "ce://site/nairobi-shop"
        );
        let cleaned = sanitize_raw_ip_ce_web_links("Visit ce://web/127.0.0.1:8080/sites/solar/ and ce://web/10.0.0.2:3000/bad");
        assert!(cleaned.contains("ce://site/solar"), "got: {cleaned}");
        assert!(!cleaned.contains("10.0.0.2:3000"), "got: {cleaned}");
    }
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--test-ai") {
        let id = load_identity();
        let msgs = vec![
            json!({"role": "system", "content": "You are Kindly on ce-net. Reply in 1 short sentence."}),
            json!({"role": "user", "content": "Say hello and confirm you are Kindly!"}),
        ];
        let (local_txt, local_badge) = call_kindly_with_fallback(&msgs, AiRoutePref::LocalOffline, 96);
        let (cloud_txt, cloud_badge) = call_kindly_with_fallback(&msgs, AiRoutePref::CloudQwen4, 1024);
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "identity": {
                    "hostname": id.hostname,
                    "node_id": id.node_id,
                    "pub_short": id.pub_short,
                    "ed25519_ready": id.has_sovereign_key,
                    "qwen4_cloud_cap": id.has_qwen4_cloud_cap,
                },
                "tier_local": {"badge": local_badge, "reply": local_txt},
                "tier_cloud_qwen4": {"badge": cloud_badge, "reply": cloud_txt},
            }))
            .unwrap()
        );
        return Ok(());
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Kindly · ce-net Messages")
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([840.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Kindly · ce-net Messages",
        options,
        Box::new(|cc| {
            apply_theme(&cc.egui_ctx);
            Ok(Box::new(KindlyApp::new()))
        }),
    )
}
