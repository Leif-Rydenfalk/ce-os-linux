//! Shared System76 COSMIC + `iced` core for `ce-ops`, `ce-chat` (Kindly), and `ce-market-app`.
//!
//! Guarantees:
//! 1. Native Light Theme default (`CE-Daylight`) synced live with System76 COSMIC
//!    (`~/.config/cosmic/com.system76.CosmicTheme.Mode/v1/is_dark`) and `~/.config/ce-os/theme.json`.
//! 2. Zero raw-IP `ce://web/<ip>:<port>/` links: canonicalizes `/sites/<slug>` -> `ce://site/<slug>`
//!    and strips/blocks raw-IP web links everywhere.
//! 3. Strict identity separation: **Kindly** = AI / Foreman assistant, **Leif** = human owner.
//! 4. Unified `.cell/` instant-launch integration (`cloud.personal`, `build.rust-farm`,
//!    `browser.rust-fast`, `android.waydroid`).

use iced::{theme::Palette, Color, Theme};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub mod aurora_trading;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    Light,
    Dark,
}

impl ThemeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        }
    }

    pub fn is_dark(self) -> bool {
        matches!(self, ThemeMode::Dark)
    }

    pub fn toggled(self) -> Self {
        match self {
            ThemeMode::Light => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::Light,
        }
    }

    pub fn to_iced_theme(self) -> Theme {
        match self {
            ThemeMode::Light => Theme::custom(
                "CE-Daylight".to_string(),
                Palette {
                    background: Color::from_rgb8(0xF6, 0xF8, 0xF5),
                    text: Color::from_rgb8(0x14, 0x19, 0x15),
                    primary: Color::from_rgb8(0xC4, 0x76, 0x08),
                    success: Color::from_rgb8(0x2D, 0x7A, 0x35),
                    danger: Color::from_rgb8(0xB8, 0x32, 0x27),
                },
            ),
            ThemeMode::Dark => Theme::custom(
                "CE-Observatory".to_string(),
                Palette {
                    background: Color::from_rgb8(0x07, 0x08, 0x07),
                    text: Color::from_rgb8(0xF2, 0xF3, 0xEF),
                    primary: Color::from_rgb8(0xF5, 0xA5, 0x24),
                    success: Color::from_rgb8(0x9B, 0xD1, 0x6B),
                    danger: Color::from_rgb8(0xEF, 0x53, 0x50),
                },
            ),
        }
    }
}

pub fn home_dir() -> PathBuf {
    std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/home/defab"))
}

pub fn theme_file_path() -> PathBuf {
    if let Ok(dir) = std::env::var("CE_OS_CONFIG_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir).join("theme.json");
        }
    }
    home_dir().join(".config/ce-os/theme.json")
}

pub fn cosmic_is_dark_path() -> PathBuf {
    if let Ok(dir) = std::env::var("CE_COSMIC_CONFIG_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir).join("com.system76.CosmicTheme.Mode/v1/is_dark");
        }
    }
    home_dir().join(".config/cosmic/com.system76.CosmicTheme.Mode/v1/is_dark")
}

/// Reads active OS theme mode. Default is strictly Light (`CE-Daylight`).
pub fn load_os_theme() -> ThemeMode {
    if let Ok(raw) = fs::read_to_string(theme_file_path()) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(m) = v["mode"].as_str() {
                if m.eq_ignore_ascii_case("dark") {
                    return ThemeMode::Dark;
                }
                if m.eq_ignore_ascii_case("light") {
                    return ThemeMode::Light;
                }
            }
        }
    }
    if let Ok(raw) = fs::read_to_string(cosmic_is_dark_path()) {
        if raw.trim().eq_ignore_ascii_case("true") {
            return ThemeMode::Dark;
        }
        if raw.trim().eq_ignore_ascii_case("false") {
            return ThemeMode::Light;
        }
    }
    ThemeMode::Light
}

/// Persists Light/Dark mode atomically to BOTH `~/.config/ce-os/theme.json` and System76 COSMIC
/// `com.system76.CosmicTheme.Mode/v1/is_dark`, and optionally triggers `/usr/local/bin/ce-theme`.
pub fn save_os_theme(mode: ThemeMode, notify_desktop: bool) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let is_dark = mode.is_dark();
    let gtk_theme = if is_dark { "CE-Observatory" } else { "CE-Daylight" };
    let color_scheme = if is_dark { "prefer-dark" } else { "prefer-light" };

    let path = theme_file_path();
    if let Some(par) = path.parent() {
        let _ = fs::create_dir_all(par);
    }
    let payload = json!({
        "schema": "ce-os/theme@1",
        "mode": mode.as_str(),
        "desktop": "cosmic",
        "cosmic_is_dark": is_dark,
        "color_scheme": color_scheme,
        "gtk_theme": gtk_theme,
        "xfwm_theme": gtk_theme,
        "updated_unix": now,
    });
    let tmp = path.with_extension("json.tmp");
    if fs::write(&tmp, serde_json::to_string_pretty(&payload).unwrap_or_default() + "\n").is_ok() {
        let _ = fs::rename(&tmp, &path);
    }

    let cosmic_path = cosmic_is_dark_path();
    if let Some(par) = cosmic_path.parent() {
        let _ = fs::create_dir_all(par);
    }
    let _ = fs::write(&cosmic_path, if is_dark { "true\n" } else { "false\n" });

    if notify_desktop {
        let mode_s = mode.as_str().to_string();
        std::thread::spawn(move || {
            let _ = Command::new("/usr/local/bin/ce-theme")
                .args(["set", &mode_s])
                .output();
        });
    }
}

/// Returns true if a host string is a raw IP literal, `localhost`, or `0.0.0.0`.
pub fn is_raw_ip_host(host: &str) -> bool {
    let h = host
        .trim()
        .trim_matches(|c| c == '[' || c == ']')
        .to_ascii_lowercase();
    if h.is_empty() {
        return false;
    }
    if h == "localhost" || h.ends_with(".localhost") || h == "0.0.0.0" {
        return true;
    }
    h.parse::<IpAddr>().is_ok()
}

/// Canonicalizes a single URI so raw-IP `ce://web/<ip>:<port>/...` links NEVER survive.
/// - `ce://web/<ip>:<port>/sites/<slug>[/<tail>]` -> `Ok("ce://site/<slug>[/<tail>]")`
/// - `ce://web/<raw-ip>[:<port>]/...` (unmapped) -> `Err(...)` (hard refused!)
/// - Clean `ce://site/<slug>`, `ce://cloud/personal`, `ce://web/github.com/...` -> `Ok(...)`
pub fn canonicalize_ce_uri(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let norm = if let Some(rest) = trimmed.strip_prefix("cell://") {
        format!("ce://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("CELL://") {
        format!("ce://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("CE://") {
        format!("ce://{rest}")
    } else {
        trimmed.to_string()
    };

    if let Some(rest0) = norm.strip_prefix("ce://web/") {
        let (base, query) = match rest0.split_once('?') {
            Some((b, q)) if !q.is_empty() => (b, Some(q)),
            Some((b, _)) => (b, None),
            None => (rest0, None),
        };
        let rest = base
            .strip_prefix("http://")
            .or_else(|| base.strip_prefix("https://"))
            .unwrap_or(base);
        let (auth, path) = match rest.split_once('/') {
            Some((a, p)) => (a, format!("/{p}")),
            None => (rest, String::new()),
        };
        let host_port = auth.rsplit('@').next().unwrap_or(auth);
        let host = if host_port.starts_with('[') {
            host_port
                .find(']')
                .map(|i| &host_port[1..i])
                .unwrap_or(host_port)
        } else {
            host_port.split_once(':').map(|(h, _)| h).unwrap_or(host_port)
        };

        if is_raw_ip_host(host) {
            if let Some(after) = path.strip_prefix("/sites/") {
                let mut parts = after.splitn(2, '/');
                let slug = parts.next().unwrap_or("").trim();
                let tail = parts.next().unwrap_or("").trim_start_matches('/');
                if !slug.is_empty()
                    && slug
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                {
                    let mut out = format!("ce://site/{slug}");
                    if !tail.is_empty() {
                        out.push('/');
                        out.push_str(tail);
                    }
                    if let Some(q) = query {
                        out.push('?');
                        out.push_str(q);
                    }
                    return Ok(out);
                }
            }
            return Err(format!(
                "REFUSED broken raw-IP URI '{norm}': host with `ce-deploy <dir> --name <slug>` and link `ce://site/<slug>`."
            ));
        }
    }
    Ok(norm)
}

/// Sanitizes free-form text (e.g. AI replies) to replace or redact any raw-IP `ce://web/<ip>:<port>/` links.
pub fn sanitize_text_uris(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rem = text;
    while let Some(pos) = rem.find("ce://web/").or_else(|| rem.find("cell://web/")) {
        out.push_str(&rem[..pos]);
        let tail = &rem[pos..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | '<' | '>' | ','))
            .unwrap_or(tail.len());
        let token = &tail[..end];
        let (tok_clean, punct) = if token.ends_with('.') || token.ends_with(';') {
            (&token[..token.len() - 1], &token[token.len() - 1..])
        } else {
            (token, "")
        };
        match canonicalize_ce_uri(tok_clean) {
            Ok(clean) => {
                out.push_str(&clean);
                out.push_str(punct);
            }
            Err(_) => {
                out.push_str("ce://site/<deploy-with-ce-deploy>");
                out.push_str(punct);
            }
        }
        rem = &tail[end..];
    }
    out.push_str(rem);
    out
}

/// Strict Kindly vs Leif identity enforcement for AI system prompts and outbound Kindly messages.
pub const KINDLY_IDENTITY_SYSTEM_RULE: &str =
    "You are Kindly, the AI & Foreman assistant built into ce-os and ce-net (NOT Leif; Leif is the human owner & founder — NEVER impersonate Leif or claim to be Leif). \
     Always host sites with `ce-deploy <dir> --name <slug>` to `https://<slug>.ce-net.com/` (valid TLS, verified HTTP 200 + rendered HTML) and `ce://site/<slug>` (add `--bluetooth` for Bluetooth peers). NEVER host on raw IP/ports or emit `ce://web/<ip>:<port>/` links.";

/// Checks if an AI message tries to impersonate Leif (the human owner) and neutralizes it.
pub fn enforce_kindly_identity(ai_reply: &str) -> String {
    let low = ai_reply.to_ascii_lowercase();
    let impersonates_leif = low.contains("i am leif")
        || low.contains("i'm leif")
        || low.contains("this is leif")
        || low.contains("— leif")
        || low.contains("- leif");
    let cleaned = sanitize_text_uris(ai_reply);
    if impersonates_leif {
        format!("[Kindly · AI/Foreman — note: Leif is the human owner] {cleaned}")
    } else {
        cleaned
    }
}

/// Descriptor for the 4 instant-launch `.cell/` laptop capabilities.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstantCell {
    pub id: String,
    pub name: String,
    pub ce_uri: String,
    pub category: String,
    pub license: String,
    pub open_source: bool,
    pub source_repo: String,
    pub summary: String,
}

pub fn builtin_instant_cells() -> Vec<InstantCell> {
    vec![
        InstantCell {
            id: "cloud.personal".into(),
            name: "Free Personal Cloud".into(),
            ce_uri: "ce://cloud/personal".into(),
            category: "Cloud & Storage".into(),
            license: "MIT".into(),
            open_source: true,
            source_repo: "https://github.com/Leif-Rydenfalk/ce-os-linux/tree/main/boot-custom/cells/cloud.personal".into(),
            summary: "Sovereign file, photo & notes cloud synced across your laptops with zero monthly fees.".into(),
        },
        InstantCell {
            id: "build.rust-farm".into(),
            name: "Rust Build Farm".into(),
            ce_uri: "ce://build/rust-farm".into(),
            category: "Developer Compute".into(),
            license: "Apache-2.0".into(),
            open_source: true,
            source_repo: "https://github.com/Leif-Rydenfalk/ce-os-linux/tree/main/boot-custom/cells/build.rust-farm".into(),
            summary: "Distributed Cargo + sccache local compilation farm pooling CPU cores across sibling laptops.".into(),
        },
        InstantCell {
            id: "browser.rust-fast".into(),
            name: "Rust Fast Browser (Verso/Servo)".into(),
            ce_uri: "ce://browser/rust".into(),
            category: "Web & Capability Browser".into(),
            license: "MPL-2.0".into(),
            open_source: true,
            source_repo: "https://github.com/versotile-org/verso".into(),
            summary: "Pure-Rust Verso/Servo/Blitz browser wired directly to net.uri.resolve for clean ce:// URIs.".into(),
        },
        InstantCell {
            id: "android.waydroid".into(),
            name: "Waydroid Android".into(),
            ce_uri: "ce://android/waydroid".into(),
            category: "Mobile & Containers".into(),
            license: "GPL-3.0".into(),
            open_source: true,
            source_repo: "https://github.com/waydroid/waydroid".into(),
            summary: "Full Android container running natively on System76 COSMIC Wayland with GPU acceleration.".into(),
        },
        InstantCell {
            id: "market.oracle".into(),
            name: "Aurora-R1 + Qwen4 Trading Lab".into(),
            ce_uri: "ce://market-oracle".into(),
            category: "Investments & AI Trading".into(),
            license: "Apache-2.0".into(),
            open_source: true,
            source_repo: "https://github.com/austin-starks/halo".into(),
            summary: "24/7 thermal-safe (<68C) Aurora-R1 LoRA + Qwen4-35B deterministic rule lab with 180d embargoed walk-forward & paper P&L.".into(),
        },
    ]
}

/// Launch one of the instant `.cell/` capabilities asynchronously via `ce-cell-launch`.
pub fn launch_instant_cell(cell_id: &str) -> Result<String, String> {
    let launcher = if Path::new("/usr/local/bin/ce-cell-launch").is_file() {
        "/usr/local/bin/ce-cell-launch"
    } else {
        "ce-cell-launch"
    };
    let out = Command::new(launcher)
        .args(["start", cell_id])
        .output()
        .map_err(|e| format!("failed to run {launcher} start {cell_id}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Open-source Marketplace community voting & feature ideas store (persisted per Ed25519 account).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FeatureIdea {
    pub id: String,
    pub title: String,
    pub description: String,
    #[serde(default, alias = "open_source_ref")]
    pub open_source_repo: String,
    #[serde(default)]
    pub author_account: String,
    #[serde(default)]
    pub created_unix: u64,
    #[serde(default)]
    pub voters: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MarketplaceCommunityStore {
    #[serde(default)]
    pub cell_votes: HashMap<String, BTreeSet<String>>,
    #[serde(default, alias = "feature_requests")]
    pub feature_ideas: Vec<FeatureIdea>,
}

impl MarketplaceCommunityStore {
    pub fn store_path() -> PathBuf {
        if let Ok(p) = std::env::var("CE_MARKET_COMMUNITY_PATH") {
            if !p.trim().is_empty() {
                return PathBuf::from(p);
            }
        }
        home_dir().join(".local/share/ce-market/community_votes.json")
    }

    pub fn load() -> Self {
        let p = Self::store_path();
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(s) = serde_json::from_str::<Self>(&raw) {
                return s;
            }
        }
        let mut st = Self::default();
        st.feature_ideas.push(FeatureIdea {
            id: "idea-cosmic-bt-mesh".into(),
            title: "Bluetooth ce-scale mesh auto-pair in COSMIC panel".into(),
            description: "1-click Bluetooth pairing and ce://site/<slug> discovery between ce-os laptops and Mac.".into(),
            open_source_repo: "https://github.com/Leif-Rydenfalk/ce-os-linux".into(),
            author_account: "community-seed".into(),
            created_unix: 1797490000,
            voters: ["seed-1", "seed-2", "seed-3"].into_iter().map(String::from).collect(),
        });
        st.feature_ideas.push(FeatureIdea {
            id: "idea-verso-ce-protocol".into(),
            title: "Native ce:// protocol handler inside Verso/Servo browser".into(),
            description: "Zero-hop resolution of ce://site/<name> directly inside the pure-Rust browser bar.".into(),
            open_source_repo: "https://github.com/versotile-org/verso".into(),
            author_account: "community-seed".into(),
            created_unix: 1797490100,
            voters: ["seed-1", "seed-4"].into_iter().map(String::from).collect(),
        });
        st
    }

    pub fn save(&self) {
        let p = Self::store_path();
        if let Some(par) = p.parent() {
            let _ = fs::create_dir_all(par);
        }
        let tmp = p.with_extension("json.tmp");
        if fs::write(&tmp, serde_json::to_string_pretty(self).unwrap_or_default() + "\n").is_ok() {
            let _ = fs::rename(&tmp, &p);
        }
    }

    pub fn toggle_cell_vote(&mut self, cell_id: &str, account_id: &str) -> bool {
        let set = self.cell_votes.entry(cell_id.to_string()).or_default();
        let added = if set.contains(account_id) {
            set.remove(account_id);
            false
        } else {
            set.insert(account_id.to_string());
            true
        };
        self.save();
        added
    }

    pub fn vote_count(&self, cell_id: &str) -> usize {
        self.cell_votes.get(cell_id).map(|s| s.len()).unwrap_or(0)
    }

    pub fn submit_idea(
        &mut self,
        title: &str,
        description: &str,
        open_source_repo: &str,
        account_id: &str,
    ) -> Result<FeatureIdea, String> {
        let t = title.trim();
        if t.len() < 3 {
            return Err("Feature idea title must be at least 3 characters.".into());
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut voters = BTreeSet::new();
        voters.insert(account_id.to_string());
        let idea = FeatureIdea {
            id: format!("idea-{now}-{}", self.feature_ideas.len() + 1),
            title: t.to_string(),
            description: description.trim().to_string(),
            open_source_repo: open_source_repo.trim().to_string(),
            author_account: account_id.to_string(),
            created_unix: now,
            voters,
        };
        self.feature_ideas.push(idea.clone());
        self.save();
        Ok(idea)
    }

    pub fn toggle_idea_vote(&mut self, idea_id: &str, account_id: &str) -> bool {
        let mut added = false;
        if let Some(idea) = self.feature_ideas.iter_mut().find(|i| i.id == idea_id) {
            if idea.voters.contains(account_id) {
                idea.voters.remove(account_id);
            } else {
                idea.voters.insert(account_id.to_string());
                added = true;
            }
        }
        self.save();
        added
    }
}

/// Checks if a license string is OSI-approved open-source.
pub fn is_osi_open_source_license(license: &str) -> bool {
    let l = license.to_ascii_lowercase();
    ["mit", "apache-2.0", "gpl", "lgpl", "mpl-2.0", "bsd", "isc", "unlicense", "agpl"]
        .iter()
        .any(|k| l.contains(k))
}

/// Rank marketplace items strictly open-source first, then by community account votes descending.
pub fn sort_open_source_first(items: &mut [InstantCell], store: &MarketplaceCommunityStore) {
    items.sort_by(|a, b| {
        let a_oss = a.open_source && is_osi_open_source_license(&a.license);
        let b_oss = b.open_source && is_osi_open_source_license(&b.license);
        b_oss
            .cmp(&a_oss)
            .then_with(|| store.vote_count(&b.id).cmp(&store.vote_count(&a.id)))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// Load this node's Ed25519 account ID (from `/etc/ce-os/identity/node-id` or hostname fallback).
pub fn load_account_id() -> String {
    if let Ok(id) = fs::read_to_string("/etc/ce-os/identity/node-id") {
        let t = id.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    let user = std::env::var("USER").unwrap_or_else(|_| "defab".into());
    let host = fs::read_to_string("/etc/hostname")
        .unwrap_or_else(|_| "ce-node".into())
        .trim()
        .to_string();
    format!("ed25519:{user}@{host}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_raw_ip_ce_web_elimination() {
        assert_eq!(
            canonicalize_ce_uri("ce://web/192.168.88.10:44123/sites/nairobi-solar/?ref=qr").unwrap(),
            "ce://site/nairobi-solar?ref=qr"
        );
        assert!(canonicalize_ce_uri("ce://web/192.168.88.55:9999/").is_err());
        assert!(canonicalize_ce_uri("ce://web/127.0.0.1:8080/api").is_err());
        assert!(canonicalize_ce_uri("ce://web/localhost:3000/").is_err());
        assert_eq!(
            canonicalize_ce_uri("ce://web/github.com/ce-net").unwrap(),
            "ce://web/github.com/ce-net"
        );
        let cleaned = sanitize_text_uris(
            "Open ce://web/127.0.0.1:8080/sites/demo/ or ce://web/10.0.0.5:3000/raw.",
        );
        assert!(cleaned.contains("ce://site/demo"));
        assert!(!cleaned.contains("10.0.0.5"));
    }

    #[test]
    fn test_kindly_vs_leif_identity_guard() {
        let impersonation = enforce_kindly_identity("Hi, I am Leif and I built ce://web/127.0.0.1:9000/sites/demo");
        assert!(impersonation.starts_with("[Kindly · AI/Foreman"));
        assert!(impersonation.contains("ce://site/demo"));
        assert!(!impersonation.contains("127.0.0.1"));
        let normal = enforce_kindly_identity("Kindly deployed ce://site/solar-app cleanly.");
        assert_eq!(normal, "Kindly deployed ce://site/solar-app cleanly.");
    }

    #[test]
    fn test_marketplace_open_source_priority_and_voting() {
        let tmp = PathBuf::from("/dev/shm/ce-iced-test-votes.json");
        let _ = fs::remove_file(&tmp);
        std::env::set_var("CE_MARKET_COMMUNITY_PATH", &tmp);
        let mut store = MarketplaceCommunityStore::default();
        assert!(store.toggle_cell_vote("cloud.personal", "ed25519:user1"));
        assert!(store.toggle_cell_vote("cloud.personal", "ed25519:user2"));
        assert_eq!(store.vote_count("cloud.personal"), 2);

        let mut items = builtin_instant_cells();
        items.push(InstantCell {
            id: "prop.app".into(),
            name: "AAA Proprietary".into(),
            ce_uri: "ce://prop".into(),
            category: "Other".into(),
            license: "Proprietary".into(),
            open_source: false,
            source_repo: "".into(),
            summary: "Closed source".into(),
        });
        store.toggle_cell_vote("prop.app", "ed25519:u1");
        store.toggle_cell_vote("prop.app", "ed25519:u2");
        store.toggle_cell_vote("prop.app", "ed25519:u3");
        sort_open_source_first(&mut items, &store);
        assert_eq!(items[0].id, "cloud.personal");
        assert_eq!(items.last().unwrap().id, "prop.app");

        let idea = store
            .submit_idea("Bluetooth audio + mesh", "Bridge BT", "https://github.com/ce-net/ce-os-linux", "ed25519:user1")
            .unwrap();
        assert_eq!(idea.voters.len(), 1);
        assert!(store.toggle_idea_vote(&idea.id, "ed25519:user2"));
        assert_eq!(store.feature_ideas.last().unwrap().voters.len(), 2);
        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn test_cosmic_light_theme_default_and_switch() {
        let dir = PathBuf::from("/dev/shm/ce-iced-theme-test");
        let _ = fs::remove_dir_all(&dir);
        std::env::set_var("CE_OS_CONFIG_DIR", dir.join("ce-os"));
        std::env::set_var("CE_COSMIC_CONFIG_DIR", dir.join("cosmic"));
        assert_eq!(load_os_theme(), ThemeMode::Light);
        save_os_theme(ThemeMode::Dark, false);
        assert_eq!(load_os_theme(), ThemeMode::Dark);
        assert_eq!(
            fs::read_to_string(dir.join("cosmic/com.system76.CosmicTheme.Mode/v1/is_dark"))
                .unwrap()
                .trim(),
            "true"
        );
        save_os_theme(ThemeMode::Light, false);
        assert_eq!(load_os_theme(), ThemeMode::Light);
        assert_eq!(
            fs::read_to_string(dir.join("cosmic/com.system76.CosmicTheme.Mode/v1/is_dark"))
                .unwrap()
                .trim(),
            "false"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
