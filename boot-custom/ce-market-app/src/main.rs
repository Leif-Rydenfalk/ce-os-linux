//! [neon] `ce-market-app` v0.1.0 — Pure Native Rust Open-Source `.cell` Capability Marketplace,
//! Cluster App Manager, Endless Cloud + Local Compute Pool & 1-Click Publisher for `ce-os` / `ce-net`.

use eframe::egui;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod superapp_tab;
mod theme;
use superapp_tab::SuperAppState;
use theme::ThemeMode;

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn home_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/home/defab".into()))
}

fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
        if out.len() >= 32 {
            break;
        }
    }
    let t = out.trim_matches('-').to_string();
    if t.is_empty() {
        format!("cell-{}", now_unix() % 10000)
    } else {
        t
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MarketTab {
    Discover,
    SuperApp,
    MyApps,
    FeatureRequests,
    ComputeEconomy,
    Publish,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct MarketCell {
    slug: String,
    name: String,
    uri: String,
    #[serde(default = "def_ver")]
    version: String,
    #[serde(default = "def_cat")]
    category: String,
    #[serde(default = "def_lic")]
    license: String,
    description: String,
    #[serde(default)]
    capabilities: Vec<String>,
    #[serde(default)]
    repo: String,
    #[serde(default = "def_true")]
    open_source: bool,
    #[serde(default)]
    instant_cell: Option<String>,
}

fn def_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct FeatureRequest {
    id: String,
    title: String,
    category: String,
    description: String,
    open_source_ref: String,
    author_handle: String,
    author_account_id: String,
    created_unix: u64,
    voters: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CommunityStore {
    /// cell slug -> set of unique Ed25519 account IDs that upvoted this cell
    #[serde(default)]
    cell_votes: HashMap<String, BTreeSet<String>>,
    /// submitted feature requests with per-account upvotes
    #[serde(default)]
    feature_requests: Vec<FeatureRequest>,
}

#[derive(Clone, Debug)]
struct AccountIdentity {
    account_id: String,
    handle: String,
}

fn load_account_identity() -> AccountIdentity {
    let mut handle = String::new();
    let prof_p = home_dir().join(".ce-net/profile.json");
    if let Ok(raw) = fs::read_to_string(&prof_p) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(h) = v["handle"].as_str() {
                if !h.trim().is_empty() {
                    handle = h.trim().to_string();
                }
            }
        }
    }
    let node_id = fs::read_to_string("/etc/ce-os/identity/node_id")
        .or_else(|_| fs::read_to_string("/etc/hostname"))
        .unwrap_or_else(|_| "ce-account-local".into())
        .trim()
        .to_string();
    if handle.is_empty() {
        handle = format!("@{}", node_id.to_ascii_lowercase());
    }
    AccountIdentity {
        account_id: node_id,
        handle,
    }
}

fn community_store_path() -> PathBuf {
    if let Ok(p) = std::env::var("CE_MARKET_COMMUNITY_STORE") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    home_dir().join(".local/share/ce-market/community_votes.json")
}

fn load_community_store() -> CommunityStore {
    let p = community_store_path();
    if let Ok(raw) = fs::read_to_string(&p) {
        if let Ok(st) = serde_json::from_str::<CommunityStore>(&raw) {
            return st;
        }
    }
    let mut st = CommunityStore::default();
    st.feature_requests = vec![
        FeatureRequest {
            id: "fr-personal-cloud-sync".into(),
            title: "Encrypted Multi-Laptop Photo & Notes Auto-Sync".into(),
            category: "cloud".into(),
            description: "Automatically replicate personal cloud photos and notes across sibling ce-os laptops over LAN.".into(),
            open_source_ref: "https://github.com/ce-net/ce-os-linux".into(),
            author_handle: "@community".into(),
            author_account_id: "seed-1".into(),
            created_unix: 1765900000,
            voters: ["seed-1", "seed-2", "seed-3"].into_iter().map(String::from).collect(),
        },
        FeatureRequest {
            id: "fr-rust-farm-sccache".into(),
            title: "Zero-Config sccache + Cargo Distributed Build Telemetry".into(),
            category: "infra".into(),
            description: "Show live distributed Cargo compile jobs across both laptops inside ce-ops and ce-market-app.".into(),
            open_source_ref: "https://github.com/mozilla/sccache".into(),
            author_handle: "@community".into(),
            author_account_id: "seed-2".into(),
            created_unix: 1765900100,
            voters: ["seed-2", "seed-4"].into_iter().map(String::from).collect(),
        },
    ];
    save_community_store(&st);
    st
}

fn save_community_store(st: &CommunityStore) {
    let p = community_store_path();
    if let Some(par) = p.parent() {
        let _ = fs::create_dir_all(par);
    }
    let tmp = p.with_extension("json.tmp");
    if let Ok(raw) = serde_json::to_string_pretty(st) {
        if fs::write(&tmp, raw + "\n").is_ok() {
            let _ = fs::rename(&tmp, &p);
        }
    }
}

fn is_osi_open_source(cell: &MarketCell) -> bool {
    if !cell.open_source {
        return false;
    }
    let lic = cell.license.to_ascii_lowercase();
    let known_osi = lic.contains("mit")
        || lic.contains("apache")
        || lic.contains("gpl")
        || lic.contains("mpl")
        || lic.contains("bsd")
        || lic.contains("isc")
        || lic.contains("unlicense")
        || lic.contains("cc0");
    known_osi || !cell.repo.trim().is_empty()
}

fn toggle_cell_vote(store: &mut CommunityStore, slug: &str, account_id: &str) -> bool {
    let voters = store.cell_votes.entry(slug.to_string()).or_default();
    let added = if voters.contains(account_id) {
        voters.remove(account_id);
        false
    } else {
        voters.insert(account_id.to_string());
        true
    };
    save_community_store(store);
    added
}

fn submit_feature_request(
    store: &mut CommunityStore,
    account: &AccountIdentity,
    title: &str,
    category: &str,
    description: &str,
    open_source_ref: &str,
) -> Result<FeatureRequest, String> {
    let t = title.trim();
    let d = description.trim();
    if t.len() < 3 {
        return Err("Feature title must be at least 3 characters.".into());
    }
    if d.len() < 8 {
        return Err("Feature description must be at least 8 characters.".into());
    }
    let mut voters = BTreeSet::new();
    voters.insert(account.account_id.clone());
    let fr = FeatureRequest {
        id: format!("fr-{}-{}", slugify(t), now_unix() % 100000),
        title: t.to_string(),
        category: if category.trim().is_empty() { "open-source".into() } else { category.trim().to_string() },
        description: d.to_string(),
        open_source_ref: open_source_ref.trim().to_string(),
        author_handle: account.handle.clone(),
        author_account_id: account.account_id.clone(),
        created_unix: now_unix(),
        voters,
    };
    store.feature_requests.push(fr.clone());
    save_community_store(store);
    Ok(fr)
}

fn sort_catalog_open_source_first(cells: &mut [MarketCell], store: &CommunityStore, open_source_first: bool) {
    cells.sort_by(|a, b| {
        if open_source_first {
            let a_os = is_osi_open_source(a);
            let b_os = is_osi_open_source(b);
            if a_os != b_os {
                return b_os.cmp(&a_os);
            }
        }
        let a_instant = a.instant_cell.is_some();
        let b_instant = b.instant_cell.is_some();
        let a_votes = store.cell_votes.get(&a.slug).map(|s| s.len()).unwrap_or(0);
        let b_votes = store.cell_votes.get(&b.slug).map(|s| s.len()).unwrap_or(0);
        b_votes
            .cmp(&a_votes)
            .then_with(|| b_instant.cmp(&a_instant))
            .then_with(|| a.name.cmp(&b.name))
    });
}

fn def_ver() -> String {
    "1.0.0".into()
}
fn def_cat() -> String {
    "community".into()
}
fn def_lic() -> String {
    "MIT".into()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HostedApp {
    slug: String,
    ce_uri: String,
    endpoint: String,
    code_dir: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct ClusterSnap {
    laptops_online: usize,
    total_threads: u32,
    total_ram_gb: f32,
    total_vram_mb: u64,
    cloud_ai_ready: bool,
    local_ai_ready: bool,
    payable_kes: f64,
    avoided_cloud_kes: f64,
    verified_vouchers: u64,
    org_jobs_served: u64,
    paid_jobs_served: u64,
    peers: Vec<PeerBrief>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PeerBrief {
    hostname: String,
    ip: String,
    threads: u32,
    ram_gb: f32,
    gpu_name: String,
    vram_mb: u64,
    battery_pct: i32,
}

enum BgMsg {
    Refresh {
        catalog: Vec<MarketCell>,
        catalog_source: String,
        hosted: Vec<HostedApp>,
        cluster: ClusterSnap,
    },
    ActionDone {
        ok: bool,
        message: String,
        open_url: Option<String>,
    },
}

fn builtin_catalog() -> Vec<MarketCell> {
    vec![
        MarketCell {
            slug: "jobs-local".into(),
            name: "Physical Jobs & Real-World Earning (jobs.local@1)".into(),
            uri: "ce://jobs/local".into(),
            version: "1.0.0".into(),
            category: "jobs".into(),
            license: "MIT".into(),
            description: "Post & claim real physical jobs in Nairobi & globally with milestone escrow, M-Pesa/USD payout batches, and automatic Leif/operator/Kindly dispatch.".into(),
            capabilities: vec!["jobs.local@1".into(), "payout.mpesa".into(), "payout.usd".into()],
            repo: "https://github.com/Leif-Rydenfalk/ce-os-linux".into(),
            open_source: true,
            instant_cell: Some("jobs.local".into()),
        },
        MarketCell {
            slug: "human-fulfill".into(),
            name: "Super-App Real Fulfillment (Food, Ride, Shop & Human Bridge)".into(),
            uri: "ce://human/fulfill".into(),
            version: "1.0.0".into(),
            category: "superapp".into(),
            license: "MIT".into(),
            description: "Real Taobao-style local shop, Meituan-style food delivery, taxi/boda dispatch, Alipay/M-Pesa escrow wallet, and human.fulfill@1 operator bridge.".into(),
            capabilities: vec!["fulfill.food@1".into(), "fulfill.ride@1".into(), "fulfill.shop@1".into(), "human.fulfill@1".into()],
            repo: "https://github.com/Leif-Rydenfalk/ce-os-linux".into(),
            open_source: true,
            instant_cell: Some("human.fulfill".into()),
        },
        MarketCell {
            slug: "mail-server-local".into(),
            name: "Laptop Email Server & Human Auto-Dispatch (mail.server.local@1)".into(),
            uri: "ce://mail/local".into(),
            version: "1.0.0".into(),
            category: "comms".into(),
            license: "MIT".into(),
            description: "Local RFC 5321 SMTP server, durable Maildir & offline relay queue that emails Leif (leif@rydenfalk.com) + assigned operators and notifies Kindly.".into(),
            capabilities: vec!["mail.server.local@1".into(), "mail.smtp.local".into(), "notify.kindly".into()],
            repo: "https://github.com/Leif-Rydenfalk/ce-os-linux".into(),
            open_source: true,
            instant_cell: Some("mail.server.local".into()),
        },
        MarketCell {
            slug: "net-bt-tether".into(),
            name: "Bluetooth Internet Sharing over ce-scale (net.bt.tether@1)".into(),
            uri: "ce://net/bt-tether".into(),
            version: "1.0.0".into(),
            category: "network".into(),
            license: "MIT".into(),
            description: "Route HTTP, HTTPS CONNECT, SOCKS5, and ce-wire traffic from an offline laptop over Bluetooth RFCOMM through a connected Mac or peer laptop.".into(),
            capabilities: vec!["net.bt.tether@1".into(), "net.proxy.http".into(), "net.proxy.socks5".into()],
            repo: "https://github.com/Leif-Rydenfalk/ce-os-linux".into(),
            open_source: true,
            instant_cell: Some("net.bt.tether".into()),
        },
        MarketCell {
            slug: "cloud-personal".into(),
            name: "Free Personal Cloud Container".into(),
            uri: "ce://cloud/personal".into(),
            version: "1.0.0".into(),
            category: "cloud".into(),
            license: "MIT".into(),
            description: "Instant-launch rootless Personal Cloud container (files, photos, notes & WebDAV synced across your 2 laptops with zero monthly fees).".into(),
            capabilities: vec!["ce://cloud/personal".into(), "ce://sync/peer".into()],
            repo: "https://github.com/ce-net/ce-os-linux".into(),
            open_source: true,
            instant_cell: Some("cloud.personal".into()),
        },
        MarketCell {
            slug: "rust-build-farm".into(),
            name: "Local Rust Build Farm Cell".into(),
            uri: "ce://build/rust-farm".into(),
            version: "1.0.0".into(),
            category: "infra".into(),
            license: "MIT".into(),
            description: "Pool CPU cores & sccache across sibling laptops to compile Rust crates in parallel over LAN with thermal-safe load distribution.".into(),
            capabilities: vec!["ce://build/rust-farm".into(), "ce://sync/peer".into()],
            repo: "https://github.com/ce-net/ce-os-linux".into(),
            open_source: true,
            instant_cell: Some("build.rust-farm".into()),
        },
        MarketCell {
            slug: "rust-fast-browser".into(),
            name: "Fast Rust Browser (Verso / Servo / Blitz)".into(),
            uri: "ce://browser/rust".into(),
            version: "1.0.0".into(),
            category: "browser".into(),
            license: "MPL-2.0".into(),
            description: "Ultra-fast open-source Rust browser engine launcher (Verso -> Servo -> Blitz) wired directly to net.uri.resolve for clean ce:// URIs.".into(),
            capabilities: vec!["ce://browser/rust".into(), "net.uri.resolve".into()],
            repo: "https://github.com/verso-browser/verso".into(),
            open_source: true,
            instant_cell: Some("browser.rust-fast".into()),
        },
        MarketCell {
            slug: "android-waydroid".into(),
            name: "Waydroid Android Phone Emulator Cell".into(),
            uri: "ce://android/waydroid".into(),
            version: "1.0.0".into(),
            category: "mobile".into(),
            license: "GPL-3.0".into(),
            description: "Instant-launch Waydroid container-based Android phone window right on your XFCE desktop (nested Wayland via Cage/Weston + APK installer).".into(),
            capabilities: vec!["ce://android/waydroid".into()],
            repo: "https://github.com/waydroid/waydroid".into(),
            open_source: true,
            instant_cell: Some("android.waydroid".into()),
        },
        MarketCell {
            slug: "electronics-shop-mpesa".into(),
            name: "Electronics Shop & M-Pesa Inventory".into(),
            uri: "ce://site/electronics-shop-mpesa".into(),
            version: "1.0.0".into(),
            category: "business".into(),
            license: "MIT".into(),
            description: "Local-first laptop & electronics storefront with KES stock counter, M-Pesa receipt log, and zero monthly hosting bills.".into(),
            capabilities: vec!["ce://hosting".into(), "ce://llm/auto".into(), "ce://sync/drive".into()],
            repo: "https://github.com/ce-net/starters".into(),
            open_source: true,
            instant_cell: None,
        },
        MarketCell {
            slug: "school-portal".into(),
            name: "School Portal & Free Cluster Hosting".into(),
            uri: "ce://site/school-portal".into(),
            version: "1.0.0".into(),
            category: "community".into(),
            license: "MIT".into(),
            description: "Announcements board, class timetables, homework downloads, and student showcase replicated across school laptops for KES 0.".into(),
            capabilities: vec!["ce://hosting".into(), "ce://llm/qwen4-local".into()],
            repo: "https://github.com/ce-net/starters".into(),
            open_source: true,
            instant_cell: None,
        },
        MarketCell {
            slug: "car-parts-logistics".into(),
            name: "Car Parts Inventory & Logistics".into(),
            uri: "ce://site/car-parts-logistics".into(),
            version: "1.0.0".into(),
            category: "business".into(),
            license: "MIT".into(),
            description: "Part SKU & vehicle lookup, shelf/bin locations, KES supplier quotes, low-stock alerts, and boda-boda dispatch sheet.".into(),
            capabilities: vec!["ce://hosting".into(), "ce://sync/drive".into()],
            repo: "https://github.com/ce-net/starters".into(),
            open_source: true,
            instant_cell: None,
        },
        MarketCell {
            slug: "clinic-booking".into(),
            name: "Neighborhood Clinic & Pharmacy Queue".into(),
            uri: "ce://site/clinic-booking".into(),
            version: "1.0.0".into(),
            category: "community".into(),
            license: "MIT".into(),
            description: "Patient queue board, appointment booking, pharmacy stock tracker, and KES receipt summary that works 100% offline.".into(),
            capabilities: vec!["ce://hosting".into(), "ce://sync/drive".into()],
            repo: "https://github.com/ce-net/starters".into(),
            open_source: true,
            instant_cell: None,
        },
        MarketCell {
            slug: "shared-shop-db".into(),
            name: "Shared Mesh Database Starter".into(),
            uri: "ce://site/shared-shop-db".into(),
            version: "1.0.0".into(),
            category: "infra".into(),
            license: "MIT".into(),
            description: "Lightweight local-first JSON/SQLite record hub you can host on any powerful shop computer and share over Ed25519 capabilities.".into(),
            capabilities: vec!["ce://db/local".into(), "ce://sync/drive".into()],
            repo: "https://github.com/ce-net/starters".into(),
            open_source: true,
            instant_cell: None,
        },
        MarketCell {
            slug: "social-manager-ai".into(),
            name: "Local AI Social Media & Promo Studio".into(),
            uri: "ce://site/social-manager-ai".into(),
            version: "1.0.0".into(),
            category: "ai".into(),
            license: "MIT".into(),
            description: "Generate daily WhatsApp, Instagram, and TikTok posts, KES promo flyers, and customer replies using local Qwen 4 + Cloud fallback.".into(),
            capabilities: vec!["ce://llm/auto".into(), "ce://hosting".into()],
            repo: "https://github.com/ce-net/starters".into(),
            open_source: true,
            instant_cell: None,
        },
        MarketCell {
            slug: "open-cell-starter".into(),
            name: "Open-Source .cell Developer Starter".into(),
            uri: "ce://site/open-cell-starter".into(),
            version: "1.0.0".into(),
            category: "infra".into(),
            license: "MIT".into(),
            description: "Clean forkable .cell template with dna.json, Dark Observatory UI, and 1-command ce-deploy replication. Fork & customize in VS Code.".into(),
            capabilities: vec!["ce://deploy".into(), "ce://sync/drive".into()],
            repo: "https://github.com/ce-net/starters".into(),
            open_source: true,
            instant_cell: None,
        },
    ]
}

fn fetch_catalog() -> (Vec<MarketCell>, String) {
    let out = Command::new("curl")
        .args(["-fsS", "--max-time", "5", "https://ce-net.com/marketplace/cells.json"])
        .output();
    if let Ok(o) = out {
        if o.status.success() {
            if let Ok(v) = serde_json::from_slice::<Value>(&o.stdout) {
                if let Some(arr) = v["cells"].as_array() {
                    let mut live: Vec<MarketCell> = arr
                        .iter()
                        .filter_map(|c| serde_json::from_value::<MarketCell>(c.clone()).ok())
                        .collect();
                    if !live.is_empty() {
                        // Append any local built-ins not in remote catalog
                        for b in builtin_catalog() {
                            if !live.iter().any(|x| x.slug == b.slug) {
                                live.push(b);
                            }
                        }
                        return (live, "Live · ce-net.com/marketplace/cells.json".into());
                    }
                }
            }
        }
    }
    (builtin_catalog(), "Built-In Offline Open-Source Catalog".into())
}

fn scan_hosted_apps() -> Vec<HostedApp> {
    let mut apps = Vec::new();
    if let Ok(rd) = fs::read_dir("/run/ce-os/cell-registry") {
        for e in rd.flatten() {
            let fname = e.file_name().to_string_lossy().to_string();
            if fname.starts_with("site.") && fname.ends_with(".cell.json") {
                if let Ok(raw) = fs::read_to_string(e.path()) {
                    if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                        let slug = fname
                            .trim_start_matches("site.")
                            .trim_end_matches(".cell.json")
                            .to_string();
                        let ep = v["endpoint"].as_str().unwrap_or("").to_string();
                        let uri = v["ce_uri"]
                            .as_str()
                            .map(String::from)
                            .unwrap_or_else(|| format!("ce://site/{}", slug));
                        if !ep.is_empty() {
                            let synced_dir = home_dir().join("ce-os/synced").join(&slug);
                            let apps_dir = home_dir().join("apps").join(&slug);
                            let code_dir = if synced_dir.exists() {
                                synced_dir
                            } else {
                                apps_dir
                            };
                            apps.push(HostedApp {
                                slug,
                                ce_uri: uri,
                                endpoint: ep,
                                code_dir: code_dir.to_string_lossy().to_string(),
                            });
                        }
                    }
                }
            }
        }
    }
    apps.sort_by(|a, b| a.slug.cmp(&b.slug));
    apps
}

fn read_cluster_snap() -> ClusterSnap {
    let mut snap = ClusterSnap::default();
    if let Ok(raw) = fs::read_to_string("/run/ce-os/cluster-peers.json") {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            snap.laptops_online = v["peer_count"].as_u64().unwrap_or(1) as usize;
            snap.total_threads = v["total_threads"].as_u64().unwrap_or(0) as u32;
            snap.total_ram_gb = v["total_ram_gb"].as_f64().unwrap_or(0.0) as f32;
            snap.total_vram_mb = v["total_vram_mb"].as_u64().unwrap_or(0);
            if let Some(arr) = v["peers"].as_array() {
                for p in arr {
                    snap.peers.push(PeerBrief {
                        hostname: p["hostname"].as_str().unwrap_or("").into(),
                        ip: p["ip"].as_str().unwrap_or("").into(),
                        threads: p["threads"].as_u64().unwrap_or(0) as u32,
                        ram_gb: p["ram_gb"].as_f64().unwrap_or(0.0) as f32,
                        gpu_name: p["gpu_name"].as_str().unwrap_or("Integrated").into(),
                        vram_mb: p["vram_mb"].as_u64().unwrap_or(0),
                        battery_pct: p["battery_pct"].as_i64().unwrap_or(-1) as i32,
                    });
                }
            }
        }
    }
    if snap.laptops_online == 0 {
        snap.laptops_online = 1;
    }
    snap.cloud_ai_ready = std::path::Path::new("/etc/ce-os/identity/qwen4-cloud.cap").exists();
    snap.local_ai_ready = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(400))
        .timeout_read(Duration::from_millis(600))
        .build()
        .get("http://127.0.0.1:19653/health")
        .call()
        .is_ok();
    if let Ok(raw) = fs::read_to_string("/var/lib/ce-os/economy/ledger.json") {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            snap.payable_kes = v["payable_kes"].as_f64().unwrap_or(0.0);
            snap.avoided_cloud_kes = v["avoided_cloud_kes"].as_f64().unwrap_or(0.0);
            snap.verified_vouchers = v["verified_vouchers"].as_u64().unwrap_or(0);
            snap.org_jobs_served = v["org_internal_jobs_served"].as_u64().unwrap_or(0);
            snap.paid_jobs_served = v["paid_jobs_served"].as_u64().unwrap_or(0);
        }
    }
    snap
}

fn starter_cell_html(cell: &MarketCell) -> String {
    let title = cell.name.replace('<', "&lt;").replace('>', "&gt;");
    let desc = cell.description.replace('<', "&lt;").replace('>', "&gt;");
    let slug = &cell.slug;
    let uri = &cell.uri;
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width,initial-scale=1"/>
<title>{title} · ce-net</title>
<style>
  :root {{ --bg:#080a09; --card:#131815; --b:#253028; --ink:#f2f5f0; --dim:#98a69a; --gold:#f5a524; --green:#5ed187; --cyan:#5cc6e0; }}
  * {{ box-sizing:border-box; margin:0; padding:0; font-family:system-ui,-apple-system,sans-serif; }}
  body {{ background:var(--bg); color:var(--ink); padding:28px; max-width:960px; margin:0 auto; }}
  header {{ display:flex; justify-content:space-between; align-items:center; border-bottom:1px solid var(--b); padding-bottom:16px; margin-bottom:22px; gap:12px; flex-wrap:wrap; }}
  .pill {{ background:#1b2c22; color:var(--green); border:1px solid #2e4d39; padding:5px 12px; border-radius:99px; font-size:12px; font-weight:600; }}
  h1 {{ font-size:26px; color:var(--gold); }}
  .sub {{ color:var(--dim); margin-top:6px; font-size:14px; line-height:1.5; }}
  .grid {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(270px,1fr)); gap:16px; margin-bottom:20px; }}
  .card {{ background:var(--card); border:1px solid var(--b); border-radius:14px; padding:18px; }}
  input,button {{ padding:10px 12px; border-radius:10px; border:1px solid var(--b); background:#0c100d; color:var(--ink); font-size:14px; }}
  button {{ background:var(--gold); color:#111; font-weight:700; cursor:pointer; border:none; }}
  table {{ width:100%; border-collapse:collapse; margin-top:12px; }}
  th,td {{ text-align:left; padding:10px; border-bottom:1px solid var(--b); font-size:14px; }}
  th {{ color:var(--dim); }}
</style>
</head>
<body>
<header>
  <div><h1>{title}</h1><div class="sub">{desc}</div></div>
  <span class="pill">{uri} · MIT Open-Source .cell</span>
</header>
<div class="grid">
  <div class="card">
    <h3 style="color:var(--gold);margin-bottom:10px">Add Live Record</h3>
    <div style="display:flex;flex-direction:column;gap:8px">
      <input id="n" placeholder="Item / Service / Record name"/>
      <input id="p" type="number" placeholder="Price / Value (KES)"/>
      <input id="q" type="number" placeholder="Qty" value="1"/>
      <button onclick="add()">Save Record</button>
    </div>
  </div>
  <div class="card">
    <h3 style="color:var(--green);margin-bottom:10px">Cluster &amp; Sync Status</h3>
    <div id="sum" class="sub"></div>
    <p class="sub" style="margin-top:10px">Source code synced at <code>~/ce-os/synced/{slug}/</code> — edit anytime in VS Code and redeploy with <code>ce-deploy</code>.</p>
  </div>
</div>
<div class="card">
  <h3>Live Entries</h3>
  <table><thead><tr><th>Name</th><th>KES</th><th>Qty</th><th></th></tr></thead><tbody id="tb"></tbody></table>
</div>
<script>
const K='ce_market_{slug}';
const DB=`http://${{location.hostname||'127.0.0.1'}}:19740/v1/db/{slug}/records`;
let rows=JSON.parse(localStorage.getItem(K)||'[{{"n":"Starter Item","p":1500,"q":3}}]');
async function syncFromMesh(){{
  try{{
    const r=await fetch(DB); const j=await r.json();
    if(j.ok && Array.isArray(j.records) && j.records.length){{
      rows=j.records.map(x=>({{id:x.rec_id,n:x.title,p:x.price_kes,q:x.qty}}));
      render(false);
    }}
  }}catch(_e){{}}
}}
function render(save=true){{
  document.getElementById('tb').innerHTML=rows.map((r,i)=>`<tr><td>${{r.n}}</td><td>KES ${{Number(r.p).toLocaleString()}}</td><td>${{r.q}}</td><td><button style="padding:4px 10px;font-size:12px" onclick="del(${{i}})">Remove</button></td></tr>`).join('');
  const tot=rows.reduce((a,r)=>a+Number(r.p)*Number(r.q),0);
  document.getElementById('sum').innerHTML=`Records: <b>${{rows.length}}</b><br/>Total Value: <b>KES ${{tot.toLocaleString()}}</b><br/>Node: <code>${{location.host}}</code> · Replicated via <code>ce://db/mesh/{slug}</code>`;
  if(save) localStorage.setItem(K,JSON.stringify(rows));
}}
async function add(){{
  const n=document.getElementById('n').value.trim();if(!n)return;
  const p=Number(document.getElementById('p').value||0), q=Number(document.getElementById('q').value||1);
  rows.unshift({{n,p,q}}); document.getElementById('n').value=''; render();
  try{{ await fetch(DB,{{method:'POST',headers:{{'Content-Type':'application/json'}},body:JSON.stringify({{title:n,price_kes:p,qty:q}})}}); }}catch(_e){{}}
}}
function del(i){{ rows.splice(i,1); render(); }}
render(); syncFromMesh(); setInterval(syncFromMesh, 4000);
</script>
</body>
</html>
"#
    )
}

fn scaffold_cell_dir(cell: &MarketCell) -> PathBuf {
    let dir = home_dir().join("ce-os/synced").join(&cell.slug);
    let _ = fs::create_dir_all(dir.join(".cell"));
    let dna = json!({
        "schema": "ce-dot/dna@1",
        "name": format!("site.{}", cell.slug),
        "title": cell.name,
        "ce_uri": format!("ce://site/{}", cell.slug),
        "license": cell.license,
        "category": cell.category,
        "repo": cell.repo,
        "installed_at": now_unix(),
    });
    let _ = fs::write(
        dir.join(".cell/dna.json"),
        serde_json::to_string_pretty(&dna).unwrap_or_default(),
    );
    let idx = dir.join("index.html");
    if !idx.exists() {
        let _ = fs::write(&idx, starter_cell_html(cell));
    }
    dir
}

fn deploy_dir_to_cluster(dir: &str, slug: &str, replicas: usize) -> (bool, String, Option<String>) {
    let rep_s = replicas.max(1).to_string();
    let out = Command::new("sudo")
        .args(["-n", "/usr/local/bin/ce-deploy", dir, "--name", slug, "--replicas", &rep_s])
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let _txt = String::from_utf8_lossy(&o.stdout).to_string();
            let clean_uri = format!("ce://site/{}", slug);
            (
                true,
                format!("Deployed {} across {} replica(s)!", clean_uri, rep_s),
                Some(clean_uri),
            )
        }
        Ok(o) => (
            false,
            format!(
                "Deploy failed: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            ),
            None,
        ),
        Err(e) => (false, format!("Could not run ce-deploy: {}", e), None),
    }
}

fn open_app_url(url: &str) {
    let _ = Command::new("/usr/local/bin/ce-browser")
        .arg(url)
        .spawn()
        .or_else(|_| Command::new("/usr/local/bin/ce-launch-chrome").arg(url).spawn())
        .or_else(|_| Command::new("xdg-open").arg(url).spawn());
}

fn open_in_vscode(dir: &str) {
    let _ = fs::create_dir_all(dir);
    let _ = Command::new("/usr/local/bin/ce-launch-vscode")
        .arg(dir)
        .spawn()
        .or_else(|_| Command::new("code").arg("--password-store=basic").arg(dir).spawn());
}

struct MarketApp {
    tab: MarketTab,
    search: String,
    category: String,
    open_source_first: bool,
    catalog: Vec<MarketCell>,
    catalog_source: String,
    hosted: Vec<HostedApp>,
    cluster: ClusterSnap,
    account: AccountIdentity,
    community: CommunityStore,
    theme_mode: ThemeMode,
    last_theme_poll: Instant,
    busy: bool,
    toast: Option<(String, bool, Instant)>,
    // Publish form
    pub_dir: String,
    pub_slug: String,
    // Feature Request form
    fr_title: String,
    fr_category: String,
    fr_desc: String,
    fr_repo: String,
    // Super-App live state
    superapp: SuperAppState,
    // Channels
    tx: Sender<BgMsg>,
    rx: Receiver<BgMsg>,
    last_refresh: Instant,
}

impl MarketApp {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let community = load_community_store();
        let mut catalog = builtin_catalog();
        sort_catalog_open_source_first(&mut catalog, &community, true);
        let theme_mode = theme::load_os_theme();
        let account = load_account_identity();
        let superapp = SuperAppState::new(account.account_id.clone(), account.handle.clone(), String::new());
        let mut app = Self {
            tab: MarketTab::Discover,
            search: String::new(),
            category: "all".into(),
            open_source_first: true,
            catalog,
            catalog_source: "Loading...".into(),
            hosted: scan_hosted_apps(),
            cluster: read_cluster_snap(),
            account,
            community,
            theme_mode,
            last_theme_poll: Instant::now(),
            busy: false,
            toast: None,
            pub_dir: home_dir().join("ce-os/synced/my-app").to_string_lossy().to_string(),
            pub_slug: "my-app".into(),
            fr_title: String::new(),
            fr_category: "open-source".into(),
            fr_desc: String::new(),
            fr_repo: String::new(),
            superapp,
            tx,
            rx,
            last_refresh: Instant::now() - Duration::from_secs(60),
        };
        app.refresh_async();
        app
    }

    fn launch_instant_cell(&mut self, cell: MarketCell) {
        let Some(cap_name) = cell.instant_cell.clone() else {
            self.install_and_deploy(cell);
            return;
        };
        self.busy = true;
        self.set_toast(format!("Launching instant .cell/ capability {} ({})...", cell.name, cell.uri), true);
        let tx = self.tx.clone();
        let uri = cell.uri.clone();
        thread::spawn(move || {
            let launcher = if std::path::Path::new("/usr/local/bin/ce-cell-launch").exists() {
                "/usr/local/bin/ce-cell-launch".to_string()
            } else {
                format!("/opt/ce-os/cells/{}/run", cap_name)
            };
            let out = if launcher.ends_with("ce-cell-launch") {
                Command::new(&launcher).args(["start", &cap_name]).output()
            } else {
                Command::new(&launcher).output()
            };
            match out {
                Ok(o) if o.status.success() => {
                    let _ = tx.send(BgMsg::ActionDone {
                        ok: true,
                        message: format!("Instant-launched {} ({})", cell.name, uri),
                        open_url: if uri.starts_with("ce://cloud/") { Some(uri) } else { None },
                    });
                }
                Ok(o) => {
                    let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
                    let _ = tx.send(BgMsg::ActionDone {
                        ok: false,
                        message: format!("Launch {} status {}: {}", cap_name, o.status, err),
                        open_url: None,
                    });
                }
                Err(e) => {
                    let _ = tx.send(BgMsg::ActionDone {
                        ok: false,
                        message: format!("Could not run {}: {}", launcher, e),
                        open_url: None,
                    });
                }
            }
        });
    }

    fn set_toast(&mut self, msg: impl Into<String>, ok: bool) {
        self.toast = Some((msg.into(), ok, Instant::now()));
    }

    fn refresh_async(&mut self) {
        self.last_refresh = Instant::now();
        let tx = self.tx.clone();
        thread::spawn(move || {
            let (catalog, catalog_source) = fetch_catalog();
            let hosted = scan_hosted_apps();
            let cluster = read_cluster_snap();
            let _ = tx.send(BgMsg::Refresh {
                catalog,
                catalog_source,
                hosted,
                cluster,
            });
        });
    }

    fn install_and_deploy(&mut self, cell: MarketCell) {
        self.busy = true;
        self.set_toast(format!("Installing & replicating {} across cluster...", cell.name), true);
        let replicas = self.cluster.laptops_online.max(1);
        let tx = self.tx.clone();
        thread::spawn(move || {
            let dir = scaffold_cell_dir(&cell);
            let (ok, message, open_url) =
                deploy_dir_to_cluster(&dir.to_string_lossy(), &cell.slug, replicas);
            let _ = tx.send(BgMsg::ActionDone { ok, message, open_url });
        });
    }
}

impl eframe::App for MarketApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                BgMsg::Refresh {
                    catalog,
                    catalog_source,
                    hosted,
                    cluster,
                } => {
                    let mut sorted = catalog;
                    sort_catalog_open_source_first(&mut sorted, &self.community, self.open_source_first);
                    self.catalog = sorted;
                    self.catalog_source = catalog_source;
                    self.hosted = hosted;
                    self.cluster = cluster;
                }
                BgMsg::ActionDone {
                    ok,
                    message,
                    open_url,
                } => {
                    self.busy = false;
                    self.set_toast(message, ok);
                    if let Some(u) = open_url {
                        open_app_url(&u);
                    }
                    self.refresh_async();
                }
            }
        }
        if self.last_theme_poll.elapsed() >= Duration::from_secs(1) {
            self.last_theme_poll = Instant::now();
            let disk_mode = theme::load_os_theme();
            if disk_mode != self.theme_mode {
                self.theme_mode = disk_mode;
                theme::apply_visuals(ctx, disk_mode);
            }
        }
        if self.last_refresh.elapsed() >= Duration::from_secs(12) {
            self.refresh_async();
        }
        ctx.request_repaint_after(Duration::from_millis(300));

        // Top Header Bar
        egui::TopBottomPanel::top("top_bar")
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_rail())
                    .stroke(egui::Stroke::new(1.0, theme::border()))
                    .inner_margin(egui::Margin::symmetric(18, 12)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("ce-net Marketplace")
                                    .size(20.0)
                                    .strong()
                                    .color(theme::amber()),
                            );
                            ui.add_space(8.0);
                            egui::Frame::new()
                                .fill(theme::emerald().gamma_multiply(0.14))
                                .stroke(egui::Stroke::new(1.0, theme::emerald().gamma_multiply(0.5)))
                                .corner_radius(10.0)
                                .inner_margin(egui::Margin::symmetric(8, 2))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{} Laptop{} Online · Unlimited Mesh",
                                            self.cluster.laptops_online,
                                            if self.cluster.laptops_online == 1 { "" } else { "s" }
                                        ))
                                        .size(11.0)
                                        .strong()
                                        .color(theme::emerald()),
                                    );
                                });
                        });
                        ui.label(
                            egui::RichText::new(format!(
                                "Open-Source .cell Capabilities · {} · 100% Reinvestment Open AI Economy",
                                self.catalog_source
                            ))
                            .size(11.5)
                            .color(theme::ink_dim()),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let t_lbl = if self.theme_mode.is_dark() { "Light Mode" } else { "Dark Mode" };
                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new(t_lbl).size(11.5).strong().color(theme::ink()))
                                    .fill(theme::bg_card())
                                    .stroke(egui::Stroke::new(1.0, theme::border()))
                                    .corner_radius(8.0),
                            )
                            .on_hover_text("Switch OS-wide Light / Dark theme (ce-theme)")
                            .clicked()
                        {
                            let next = self.theme_mode.toggled();
                            self.theme_mode = next;
                            theme::save_os_theme(next, true);
                            theme::apply_visuals(ctx, next);
                            self.set_toast(format!("Switched OS theme to {} mode", next.as_str()), true);
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("Copy 1-Command Join").size(11.5).strong().color(theme::on_accent()),
                                )
                                .fill(theme::amber())
                                .corner_radius(8.0),
                            )
                            .on_hover_text("Copy: curl -fsSL https://ce-net.com/join | sh")
                            .clicked()
                        {
                            ctx.copy_text("curl -fsSL https://ce-net.com/join | sh".into());
                            self.set_toast("Copied: curl -fsSL https://ce-net.com/join | sh", true);
                        }
                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new("Copy AI URL").size(11.5).color(theme::cyan()))
                                    .fill(theme::bg_card())
                                    .stroke(egui::Stroke::new(1.0, theme::border()))
                                    .corner_radius(8.0),
                            )
                            .on_hover_text("Copy: https://ce-net.com/ai")
                            .clicked()
                        {
                            ctx.copy_text("https://ce-net.com/ai".into());
                            self.set_toast("Copied AI instructions URL: https://ce-net.com/ai", true);
                        }
                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new("Synced Code").size(11.5).color(theme::emerald()))
                                    .fill(theme::bg_card())
                                    .stroke(egui::Stroke::new(1.0, theme::border()))
                                    .corner_radius(8.0),
                            )
                            .clicked()
                        {
                            open_in_vscode(&home_dir().join("ce-os/synced").to_string_lossy());
                        }
                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new("Shared DB").size(11.5).color(theme::violet()))
                                    .fill(theme::bg_card())
                                    .stroke(egui::Stroke::new(1.0, theme::border()))
                                    .corner_radius(8.0),
                            )
                            .on_hover_text("Open live replicated SQLite Mesh Database (ce://db/mesh)")
                            .clicked()
                        {
                            open_app_url("ce://db/mesh");
                        }
                    });
                });
            });

        // Left Navigation Sidebar
        egui::SidePanel::left("nav")
            .resizable(false)
            .exact_width(188.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_panel())
                    .stroke(egui::Stroke::new(1.0, theme::border()))
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ctx, |ui| {
                let items = [
                    (MarketTab::Discover, "Open-Source Cells", format!("{}", self.catalog.len())),
                    (MarketTab::SuperApp, "Super-App & Jobs", "LIVE".into()),
                    (MarketTab::MyApps, "My Cluster Apps", format!("{}", self.hosted.len())),
                    (MarketTab::FeatureRequests, "Votes & Requests", format!("{}", self.community.feature_requests.len())),
                    (MarketTab::ComputeEconomy, "Compute & Economy", format!("{} GB VRAM", self.cluster.total_vram_mb / 1024)),
                    (MarketTab::Publish, "Publish .cell", "+".into()),
                ];
                for (t, label, meta) in items {
                    let sel = self.tab == t;
                    let resp = egui::Frame::new()
                        .fill(if sel { theme::bg_sel() } else { theme::bg_card() })
                        .stroke(egui::Stroke::new(1.0, if sel { theme::border_gold() } else { theme::border() }))
                        .corner_radius(10.0)
                        .inner_margin(egui::Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(label)
                                        .size(13.0)
                                        .strong()
                                        .color(if sel { theme::amber() } else { theme::ink() }),
                                );
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.label(egui::RichText::new(meta).size(10.5).color(theme::cyan()));
                                });
                            });
                        })
                        .response
                        .interact(egui::Sense::click());
                    if resp.clicked() {
                        self.tab = t;
                    }
                    ui.add_space(6.0);
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    egui::Frame::new()
                        .fill(theme::bg_card())
                        .stroke(egui::Stroke::new(1.0, theme::border()))
                        .corner_radius(10.0)
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(egui::RichText::new("Endless Cloud + Local").size(11.0).strong().color(theme::amber()));
                            ui.label(
                                egui::RichText::new(format!(
                                    "Cloud Qwen4: {}\nLocal AI: {}\nMesh: {}T · {:.1} GB RAM",
                                    if self.cluster.cloud_ai_ready { "Online" } else { "Standby" },
                                    if self.cluster.local_ai_ready { "Online" } else { "Standby" },
                                    self.cluster.total_threads,
                                    self.cluster.total_ram_gb
                                ))
                                .size(10.5)
                                .color(theme::ink_soft()),
                            );
                        });
                });
            });

        // Main Content
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::bg_ground()).inner_margin(egui::Margin::same(20)))
            .show(ctx, |ui| {
                if let Some((ref txt, ok, when)) = self.toast.clone() {
                    if when.elapsed() < Duration::from_secs(6) {
                        let col = if ok { theme::emerald() } else { theme::amber() };
                        egui::Frame::new()
                            .fill(col.gamma_multiply(0.14))
                            .stroke(egui::Stroke::new(1.0, col.gamma_multiply(0.5)))
                            .corner_radius(10.0)
                            .inner_margin(egui::Margin::symmetric(14, 8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(egui::RichText::new(txt).size(12.5).color(col));
                            });
                        ui.add_space(10.0);
                    }
                }

                match self.tab {
                    MarketTab::Discover => self.ui_discover(ui),
                    MarketTab::SuperApp => self.superapp.render(ui),
                    MarketTab::MyApps => self.ui_my_apps(ui),
                    MarketTab::FeatureRequests => self.ui_feature_requests(ui),
                    MarketTab::ComputeEconomy => self.ui_compute(ui),
                    MarketTab::Publish => self.ui_publish(ui),
                }
            });
    }
}

impl MarketApp {
    fn ui_discover(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("Search open-source .cell apps, shops, schools, AI tools, sync...")
                    .desired_width((ui.available_width() - 95.0).max(220.0))
                    .margin(egui::vec2(12.0, 8.0)),
            );
            if ui.button("Refresh").clicked() {
                self.refresh_async();
            }
        });
        ui.add_space(10.0);

        ui.horizontal_wrapped(|ui| {
            let os_lbl = if self.open_source_first { "Open-Source First: ON" } else { "Open-Source First: OFF" };
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(os_lbl)
                            .size(11.5)
                            .strong()
                            .color(if self.open_source_first { theme::on_accent() } else { theme::ink_soft() }),
                    )
                    .fill(if self.open_source_first { theme::emerald() } else { theme::bg_card() })
                    .corner_radius(12.0),
                )
                .clicked()
            {
                self.open_source_first = !self.open_source_first;
                sort_catalog_open_source_first(&mut self.catalog, &self.community, self.open_source_first);
            }
            for cat in ["all", "cloud", "infra", "browser", "mobile", "business", "community", "ai"] {
                let sel = self.category == cat;
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(cat)
                                .size(11.5)
                                .color(if sel { theme::on_accent() } else { theme::ink_soft() }),
                        )
                        .fill(if sel { theme::amber() } else { theme::bg_card() })
                        .corner_radius(12.0),
                    )
                    .clicked()
                {
                    self.category = cat.into();
                }
            }
        });
        ui.add_space(12.0);

        let q = self.search.trim().to_lowercase();
        let cat = self.category.clone();
        let mut to_install: Option<MarketCell> = None;
        let mut to_launch_instant: Option<MarketCell> = None;
        let mut to_vote_slug: Option<String> = None;
        let acct_id = self.account.account_id.clone();

        egui::ScrollArea::vertical().show(ui, |ui| {
            for c in &self.catalog {
                if cat != "all" && c.category.to_lowercase() != cat {
                    continue;
                }
                if !q.is_empty()
                    && !c.name.to_lowercase().contains(&q)
                    && !c.description.to_lowercase().contains(&q)
                    && !c.slug.to_lowercase().contains(&q)
                {
                    continue;
                }
                let hosted_ep = self
                    .hosted
                    .iter()
                    .find(|h| h.slug == c.slug)
                    .map(|h| h.endpoint.clone());

                egui::Frame::new()
                    .fill(theme::bg_card())
                    .stroke(egui::Stroke::new(1.0, theme::border()))
                    .corner_radius(14.0)
                    .inner_margin(egui::Margin::symmetric(16, 13))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new(&c.name).size(15.5).strong().color(theme::ink()));
                                    ui.label(egui::RichText::new(&c.uri).size(11.5).color(theme::cyan()));
                                    let is_os = is_osi_open_source(c);
                                    let badge_txt = if is_os {
                                        format!("[OPEN SOURCE · {} · {}]", c.license, c.category)
                                    } else {
                                        format!("[{} · {}]", c.category, c.license)
                                    };
                                    ui.label(
                                        egui::RichText::new(badge_txt)
                                            .size(11.0)
                                            .strong()
                                            .color(if is_os { theme::emerald() } else { theme::violet() }),
                                    );
                                });
                                ui.add_space(3.0);
                                ui.label(egui::RichText::new(&c.description).size(12.5).color(theme::ink_soft()));
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if let Some(ref ep) = hosted_ep {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("Open Live").size(12.0).strong().color(theme::on_accent()),
                                            )
                                            .fill(theme::amber())
                                            .corner_radius(8.0),
                                        )
                                        .clicked()
                                    {
                                        open_app_url(&c.uri);
                                    }
                                }
                                let vote_set = self.community.cell_votes.get(&c.slug);
                                let vote_count = vote_set.map(|s| s.len()).unwrap_or(0);
                                let voted_by_me = vote_set.map(|s| s.contains(&acct_id)).unwrap_or(false);
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(format!("▲ {}", vote_count))
                                                .size(12.0)
                                                .strong()
                                                .color(if voted_by_me { theme::on_accent() } else { theme::amber() }),
                                        )
                                        .fill(if voted_by_me { theme::amber() } else { theme::bg_card_hover() })
                                        .corner_radius(8.0),
                                    )
                                    .on_hover_text(format!("Account vote ({}) — 1 vote per Ed25519 account", self.account.handle))
                                    .clicked()
                                {
                                    to_vote_slug = Some(c.slug.clone());
                                }
                                let action_lbl = if c.instant_cell.is_some() {
                                    "Instant Launch"
                                } else {
                                    "Install & Deploy"
                                };
                                if ui
                                    .add_enabled(
                                        !self.busy,
                                        egui::Button::new(
                                            egui::RichText::new(action_lbl)
                                                .size(12.0)
                                                .strong()
                                                .color(theme::on_accent()),
                                        )
                                        .fill(theme::emerald())
                                        .corner_radius(8.0),
                                    )
                                    .clicked()
                                {
                                    if c.instant_cell.is_some() {
                                        to_launch_instant = Some(c.clone());
                                    } else {
                                        to_install = Some(c.clone());
                                    }
                                }
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new("Customize Code").size(12.0).color(theme::cyan()),
                                        )
                                        .fill(theme::bg_card_hover())
                                        .corner_radius(8.0),
                                    )
                                    .clicked()
                                {
                                    let d = scaffold_cell_dir(c);
                                    open_in_vscode(&d.to_string_lossy());
                                }
                            });
                        });
                    });
                ui.add_space(8.0);
            }
        });

        if let Some(slug) = to_vote_slug {
            let added = toggle_cell_vote(&mut self.community, &slug, &self.account.account_id);
            sort_catalog_open_source_first(&mut self.catalog, &self.community, self.open_source_first);
            self.set_toast(
                if added {
                    format!("Upvoted {} as {}", slug, self.account.handle)
                } else {
                    format!("Removed vote on {} ({})", slug, self.account.handle)
                },
                true,
            );
        }
        if let Some(cell) = to_launch_instant {
            self.launch_instant_cell(cell);
        }
        if let Some(cell) = to_install {
            self.install_and_deploy(cell);
        }
    }

    fn ui_my_apps(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("Live Isolated .cell Apps Running on Your Cluster")
                    .size(18.0)
                    .strong()
                    .color(theme::emerald()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Refresh").clicked() {
                    self.refresh_async();
                }
            });
        });
        ui.add_space(12.0);

        if self.hosted.is_empty() {
            ui.label(
                egui::RichText::new("No .cell sites deployed yet — pick any starter in Discover Cells or build one in Kindly!")
                    .size(13.0)
                    .color(theme::ink_soft()),
            );
            return;
        }

        let mut redeploy: Option<(String, String)> = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for app in &self.hosted {
                egui::Frame::new()
                    .fill(theme::bg_card())
                    .stroke(egui::Stroke::new(1.0, theme::emerald().gamma_multiply(0.45)))
                    .corner_radius(14.0)
                    .inner_margin(egui::Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(egui::RichText::new(&app.slug).size(15.5).strong().color(theme::ink()));
                                ui.label(
                                    egui::RichText::new(format!("{}  ·  resolved live via net.uri.resolve", app.ce_uri))
                                        .size(12.0)
                                        .color(theme::cyan()),
                                );
                                ui.label(
                                    egui::RichText::new(format!("Code: {}", app.code_dir))
                                        .size(11.0)
                                        .color(theme::ink_dim()),
                                );
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new("Open App").size(12.5).strong().color(theme::on_accent()),
                                        )
                                        .fill(theme::amber())
                                        .corner_radius(8.0),
                                    )
                                    .clicked()
                                {
                                    open_app_url(&app.ce_uri);
                                }
                                if ui
                                    .add(
                                        egui::Button::new(egui::RichText::new("Edit Code (VS Code)").size(12.0).color(theme::cyan()))
                                            .fill(theme::bg_card_hover())
                                            .corner_radius(8.0),
                                    )
                                    .clicked()
                                {
                                    open_in_vscode(&app.code_dir);
                                }
                                if ui
                                    .add_enabled(
                                        !self.busy,
                                        egui::Button::new(egui::RichText::new("Re-Deploy").size(12.0).color(theme::emerald()))
                                            .fill(theme::bg_card_hover())
                                            .corner_radius(8.0),
                                    )
                                    .clicked()
                                {
                                    redeploy = Some((app.code_dir.clone(), app.slug.clone()));
                                }
                            });
                        });
                    });
                ui.add_space(8.0);
            }
        });

        if let Some((dir, slug)) = redeploy {
            self.busy = true;
            self.set_toast(format!("Re-deploying ce://site/{} across cluster...", slug), true);
            let replicas = self.cluster.laptops_online.max(1);
            let tx = self.tx.clone();
            thread::spawn(move || {
                let (ok, message, open_url) = deploy_dir_to_cluster(&dir, &slug, replicas);
                let _ = tx.send(BgMsg::ActionDone { ok, message, open_url });
            });
        }
    }

    fn ui_compute(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.label(
                egui::RichText::new("Shared Compute & 100% Reinvestment Open AI Economy")
                    .size(18.0)
                    .strong()
                    .color(theme::amber()),
            );
            ui.label(
                egui::RichText::new(
                    "Join with 1 command or USB stick -> immediate access to endless Cloud Qwen 4 35B + local laptop compute. All external revenue is reinvested into expanding the open network until community local compute takes over.",
                )
                .size(12.5)
                .color(theme::ink_soft()),
            );
            ui.add_space(14.0);

            ui.horizontal(|ui| {
                for (title, val, sub, col) in [
                    (
                        "LOCAL MESH SCALE",
                        format!("{} Laptops Online", self.cluster.laptops_online),
                        format!("{} CPU threads · {:.1} GB RAM · Unlimited", self.cluster.total_threads, self.cluster.total_ram_gb),
                        theme::emerald(),
                    ),
                    (
                        "CLUSTER GPU VRAM",
                        format!("{} MB VRAM", self.cluster.total_vram_mb),
                        "Discrete GPU pool across mesh".into(),
                        theme::cyan(),
                    ),
                    (
                        "REAL ED25519 ECONOMY",
                        format!("KES {:.2}", self.cluster.payable_kes),
                        format!("{} verified vouchers · Saved KES {:.2}", self.cluster.verified_vouchers, self.cluster.avoided_cloud_kes),
                        theme::amber(),
                    ),
                ] {
                    egui::Frame::new()
                        .fill(theme::bg_card())
                        .stroke(egui::Stroke::new(1.0, theme::border()))
                        .corner_radius(12.0)
                        .inner_margin(egui::Margin::same(14))
                        .show(ui, |ui| {
                            ui.set_min_width(220.0);
                            ui.label(egui::RichText::new(title).size(10.5).strong().color(theme::ink_dim()));
                            ui.label(egui::RichText::new(val).size(20.0).strong().color(col));
                            ui.label(egui::RichText::new(sub).size(11.0).color(theme::ink_soft()));
                        });
                    ui.add_space(8.0);
                }
            });

            ui.add_space(16.0);
            ui.label(egui::RichText::new("Online Compute Nodes in Your Mesh").size(15.0).strong().color(theme::ink()));
            ui.add_space(8.0);
            for p in &self.cluster.peers {
                egui::Frame::new()
                    .fill(theme::bg_card())
                    .stroke(egui::Stroke::new(1.0, theme::border()))
                    .corner_radius(10.0)
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(&p.hostname).size(13.5).strong().color(theme::ink()));
                            ui.label(egui::RichText::new(&p.ip).size(12.0).color(theme::cyan()));
                            ui.label(
                                egui::RichText::new(format!(
                                    "{}T · {:.1} GB RAM · {} ({} MB VRAM)",
                                    p.threads, p.ram_gb, p.gpu_name, p.vram_mb
                                ))
                                .size(11.5)
                                .color(theme::ink_soft()),
                            );
                        });
                    });
                ui.add_space(6.0);
            }
        });
    }

    fn ui_publish(&mut self, ui: &mut egui::Ui) {
        ui.label(
            egui::RichText::new("Publish & Replicate Any Folder as an Isolated .cell Capability")
                .size(18.0)
                .strong()
                .color(theme::amber()),
        );
        ui.label(
            egui::RichText::new("Automatically initializes .cell/dna.json if missing and replicates across all online cluster laptops via ce-deploy.")
                .size(12.5)
                .color(theme::ink_soft()),
        );
        ui.add_space(14.0);

        egui::Frame::new()
            .fill(theme::bg_card())
            .stroke(egui::Stroke::new(1.0, theme::border_gold()))
            .corner_radius(14.0)
            .inner_margin(egui::Margin::same(18))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(egui::RichText::new("Local Project Directory").size(12.0).color(theme::ink_dim()));
                ui.add(egui::TextEdit::singleline(&mut self.pub_dir).desired_width(f32::INFINITY));
                ui.add_space(10.0);
                ui.label(egui::RichText::new("App Slug (becomes ce://site/<slug>)").size(12.0).color(theme::ink_dim()));
                ui.add(egui::TextEdit::singleline(&mut self.pub_slug).desired_width(f32::INFINITY));
                ui.add_space(14.0);
                if ui
                    .add_enabled(
                        !self.busy && !self.pub_dir.trim().is_empty(),
                        egui::Button::new(
                            egui::RichText::new("Publish & Deploy Across Cluster")
                                .size(13.5)
                                .strong()
                                .color(theme::on_accent()),
                        )
                        .fill(theme::emerald())
                        .corner_radius(10.0)
                        .min_size(egui::vec2(230.0, 38.0)),
                    )
                    .clicked()
                {
                    let dir = self.pub_dir.trim().to_string();
                    let slug = slugify(&self.pub_slug);
                    let replicas = self.cluster.laptops_online.max(1);
                    self.busy = true;
                    self.set_toast(format!("Publishing {} -> ce://site/{}...", dir, slug), true);
                    let tx = self.tx.clone();
                    thread::spawn(move || {
                        let (ok, message, open_url) = deploy_dir_to_cluster(&dir, &slug, replicas);
                        let _ = tx.send(BgMsg::ActionDone { ok, message, open_url });
                    });
                }
            });
    }
    fn ui_feature_requests(&mut self, ui: &mut egui::Ui) {
        ui.label(
            egui::RichText::new("Community Voting & Open-Source Feature Requests")
                .size(18.0)
                .strong()
                .color(theme::amber()),
        );
        ui.label(
            egui::RichText::new(format!(
                "Signed in as {} (Ed25519 account `{}`). Every account gets 1 verified vote per cell or feature request — open-source projects are prioritized first.",
                self.account.handle, self.account.account_id
            ))
            .size(12.0)
            .color(theme::ink_soft()),
        );
        ui.add_space(12.0);

        egui::Frame::new()
            .fill(theme::bg_card())
            .stroke(egui::Stroke::new(1.0, theme::border_gold()))
            .corner_radius(12.0)
            .inner_margin(egui::Margin::same(14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(egui::RichText::new("Submit a New Feature Request").size(14.0).strong().color(theme::ink()));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.fr_title).hint_text("Feature title (e.g., Local Whisper Voice Notes)").desired_width(340.0));
                    ui.add(egui::TextEdit::singleline(&mut self.fr_category).hint_text("Category").desired_width(130.0));
                    ui.add(egui::TextEdit::singleline(&mut self.fr_repo).hint_text("Open-source repo URL (optional)").desired_width(250.0));
                });
                ui.add_space(6.0);
                ui.add(egui::TextEdit::multiline(&mut self.fr_desc).desired_rows(2).desired_width(f32::INFINITY).hint_text("Describe what open-source capability or OS improvement you want built..."));
                ui.add_space(8.0);
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("Submit Feature Request")
                                .size(12.5)
                                .strong()
                                .color(theme::on_accent()),
                        )
                        .fill(theme::emerald())
                        .corner_radius(8.0),
                    )
                    .clicked()
                {
                    match submit_feature_request(
                        &mut self.community,
                        &self.account,
                        &self.fr_title,
                        &self.fr_category,
                        &self.fr_desc,
                        &self.fr_repo,
                    ) {
                        Ok(fr) => {
                            self.fr_title.clear();
                            self.fr_desc.clear();
                            self.fr_repo.clear();
                            self.set_toast(format!("Submitted feature request '{}' ({})", fr.title, fr.id), true);
                        }
                        Err(e) => self.set_toast(e, false),
                    }
                }
            });

        ui.add_space(14.0);
        let mut order: Vec<usize> = (0..self.community.feature_requests.len()).collect();
        order.sort_by(|&a, &b| {
            self.community.feature_requests[b]
                .voters
                .len()
                .cmp(&self.community.feature_requests[a].voters.len())
                .then_with(|| self.community.feature_requests[b].created_unix.cmp(&self.community.feature_requests[a].created_unix))
        });

        let mut toggle_idx: Option<usize> = None;
        let mut ask_kindly: Option<String> = None;
        let acct = self.account.account_id.clone();

        egui::ScrollArea::vertical().show(ui, |ui| {
            for idx in order {
                let fr = &self.community.feature_requests[idx];
                let voted = fr.voters.contains(&acct);
                egui::Frame::new()
                    .fill(theme::bg_card())
                    .stroke(egui::Stroke::new(1.0, theme::border()))
                    .corner_radius(12.0)
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new(&fr.title).size(14.5).strong().color(theme::ink()));
                                    ui.label(egui::RichText::new(format!("[{}]", fr.category)).size(11.0).color(theme::emerald()));
                                    ui.label(egui::RichText::new(format!("by {}", fr.author_handle)).size(11.0).color(theme::ink_dim()));
                                });
                                ui.label(egui::RichText::new(&fr.description).size(12.0).color(theme::ink_soft()));
                                if !fr.open_source_ref.is_empty() {
                                    ui.label(egui::RichText::new(format!("Open-source ref: {}", fr.open_source_ref)).size(11.0).color(theme::cyan()));
                                }
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(format!("▲ {}", fr.voters.len()))
                                                .size(12.5)
                                                .strong()
                                                .color(if voted { theme::on_accent() } else { theme::amber() }),
                                        )
                                        .fill(if voted { theme::amber() } else { theme::bg_card_hover() })
                                        .corner_radius(8.0),
                                    )
                                    .clicked()
                                {
                                    toggle_idx = Some(idx);
                                }
                                if ui
                                    .add(
                                        egui::Button::new(egui::RichText::new("Ask Kindly").size(11.5).color(theme::cyan()))
                                            .fill(theme::bg_card_hover())
                                            .corner_radius(8.0),
                                    )
                                    .on_hover_text("Queue this open-source feature for Kindly / Foreman (ce-agent)")
                                    .clicked()
                                {
                                    ask_kindly = Some(format!("{}: {}", fr.title, fr.description));
                                }
                            });
                        });
                    });
                ui.add_space(6.0);
            }
        });

        if let Some(i) = toggle_idx {
            let acct_id = self.account.account_id.clone();
            if let Some(fr) = self.community.feature_requests.get_mut(i) {
                if fr.voters.contains(&acct_id) {
                    fr.voters.remove(&acct_id);
                } else {
                    fr.voters.insert(acct_id);
                }
            }
            save_community_store(&self.community);
        }
        if let Some(prompt) = ask_kindly {
            let _ = Command::new("/usr/local/bin/ce-agent")
                .args(["do", &prompt, "--cwd", &home_dir().join("dev").to_string_lossy()])
                .spawn();
            self.set_toast("Dispatched feature request to Kindly / Foreman (ce-agent)", true);
        }
    }
}

fn apply_theme(ctx: &egui::Context) {
    let mode = theme::load_os_theme();
    theme::apply_visuals(ctx, mode);
}

#[cfg(test)]
mod market_tests {
    use super::*;

    #[test]
    fn prioritizes_open_source_and_enforces_single_vote_per_account() {
        let tmp = std::env::temp_dir().join(format!("ce-market-votes-{}.json", std::process::id()));
        let _ = fs::remove_file(&tmp);
        std::env::set_var("CE_MARKET_COMMUNITY_STORE", &tmp);

        let mut store = CommunityStore::default();
        assert!(toggle_cell_vote(&mut store, "cloud-personal", "acct-alice"));
        assert_eq!(store.cell_votes["cloud-personal"].len(), 1);
        // Same account clicking again toggles off rather than stuffing duplicates!
        assert!(!toggle_cell_vote(&mut store, "cloud-personal", "acct-alice"));
        assert_eq!(store.cell_votes["cloud-personal"].len(), 0);
        assert!(toggle_cell_vote(&mut store, "cloud-personal", "acct-alice"));
        assert!(toggle_cell_vote(&mut store, "cloud-personal", "acct-bob"));
        assert_eq!(store.cell_votes["cloud-personal"].len(), 2);

        let mut cells = vec![
            MarketCell {
                slug: "closed-app".into(),
                name: "AAA Proprietary".into(),
                uri: "ce://site/closed-app".into(),
                version: "1.0.0".into(),
                category: "business".into(),
                license: "Proprietary".into(),
                description: "Closed app".into(),
                capabilities: vec![],
                repo: String::new(),
                open_source: false,
                instant_cell: None,
            },
            MarketCell {
                slug: "cloud-personal".into(),
                name: "Free Personal Cloud Container".into(),
                uri: "ce://cloud/personal".into(),
                version: "1.0.0".into(),
                category: "cloud".into(),
                license: "MIT".into(),
                description: "Open-source personal cloud".into(),
                capabilities: vec![],
                repo: "https://github.com/ce-net/ce-os-linux".into(),
                open_source: true,
                instant_cell: Some("cloud.personal".into()),
            },
        ];
        // Give proprietary app 5 votes; Open-Source First MUST STILL rank open-source above proprietary!
        for i in 0..5 {
            toggle_cell_vote(&mut store, "closed-app", &format!("u{i}"));
        }
        sort_catalog_open_source_first(&mut cells, &store, true);
        assert_eq!(cells[0].slug, "cloud-personal");

        // Submit feature request as account
        let acct = AccountIdentity { account_id: "acct-alice".into(), handle: "@alice".into() };
        let fr = submit_feature_request(&mut store, &acct, "Waydroid GPU Acceleration", "mobile", "Enable hardware Vulkan pass-through in Waydroid cell.", "https://github.com/waydroid/waydroid").unwrap();
        assert_eq!(fr.voters.len(), 1);
        assert!(fr.voters.contains("acct-alice"));

        let reloaded = load_community_store();
        assert_eq!(reloaded.feature_requests.len(), 1);
        assert_eq!(reloaded.cell_votes["cloud-personal"].len(), 2);
        let _ = fs::remove_file(&tmp);
    }
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--list-json") {
        let (catalog, src) = fetch_catalog();
        let hosted = scan_hosted_apps();
        let cluster = read_cluster_snap();
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "catalog_source": src,
                "catalog_count": catalog.len(),
                "hosted_apps_count": hosted.len(),
                "hosted_apps": hosted,
                "cluster": cluster,
            }))
            .unwrap()
        );
        return Ok(());
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ce-net Marketplace · Open-Source .cell Capabilities")
            .with_inner_size([1160.0, 740.0])
            .with_min_inner_size([840.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "ce-net Marketplace",
        options,
        Box::new(|cc| {
            apply_theme(&cc.egui_ctx);
            Ok(Box::new(MarketApp::new()))
        }),
    )
}
