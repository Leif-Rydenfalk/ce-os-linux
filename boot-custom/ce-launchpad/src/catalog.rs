//! Unified Launchpad + App Store Catalog Engine (`ui.launchpad.store@1`).
//!
//! Merges three live sources into ONE searchable grid (replacing desktop icons completely):
//! 1. Curated Open-Source App Registry (`cells/registry.oss-apps/catalog.json`, 65+ apps)
//! 2. ALL installed local `.desktop` applications (`/usr/share/applications`, `~/.local/share/applications`)
//! 3. ALL local & network `ce-net` `.cell/` capabilities (`/opt/ce-os/cells/*/.cell/dna.json`)

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const EMBEDDED_OSS_CATALOG_JSON: &str =
    include_str!("../../../cells/registry.oss-apps/catalog.json");

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppSource {
    InstalledLocal,
    OssRegistry,
    CeNetCell,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CatalogEntryRaw {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub oss_name: String,
    #[serde(default)]
    pub replaces: String,
    pub category: String,
    pub tagline: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub apt_pkg: String,
    #[serde(default)]
    pub flatpak_id: String,
    #[serde(default)]
    pub exec: String,
    #[serde(default)]
    pub ce_uri: String,
    #[serde(default)]
    pub desktop_ids: Vec<String>,
    #[serde(default)]
    pub homepage: String,
    #[serde(default)]
    pub preinstall: bool,
    #[serde(default)]
    pub offline_capable: bool,
}

#[derive(Clone, Debug, Deserialize)]
struct CatalogFile {
    apps: Vec<CatalogEntryRaw>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UnifiedApp {
    pub id: String,
    pub name: String,
    pub subtitle: String,
    pub category: String,
    pub replaces: String,
    pub license: String,
    pub exec_cmd: String,
    pub apt_pkg: String,
    pub flatpak_id: String,
    pub ce_uri: String,
    pub homepage: String,
    pub installed: bool,
    pub preinstall: bool,
    pub source: AppSource,
}

pub const CATEGORIES: &[&str] = &[
    "All",
    "Installed",
    "Office & Productivity",
    "Design & 3D",
    "Audio & Video",
    "Dev & Code",
    "Comms & Web",
    "Science & Knowledge",
    "ce-net Cells",
];

fn binary_exists_in_path(cmd: &str) -> bool {
    let bin = cmd.split_whitespace().next().unwrap_or("").trim();
    if bin.is_empty() {
        return false;
    }
    if bin.starts_with('/') {
        return Path::new(bin).is_file();
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in path_var.split(':') {
            if Path::new(dir).join(bin).is_file() {
                return true;
            }
        }
    }
    false
}

/// Parses key=value entries from a standard Freedesktop `.desktop` file.
fn parse_desktop_file(path: &Path) -> Option<(String, String, String, String)> {
    let raw = fs::read_to_string(path).ok()?;
    let mut in_entry = false;
    let mut name = String::new();
    let mut comment = String::new();
    let mut exec = String::new();
    let mut cats = String::new();
    let mut hidden = false;
    for line in raw.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_entry = l == "[Desktop Entry]";
            continue;
        }
        if !in_entry || l.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = l.split_once('=') {
            match k.trim() {
                "Name" if name.is_empty() => name = v.trim().to_string(),
                "Comment" if comment.is_empty() => comment = v.trim().to_string(),
                "GenericName" if comment.is_empty() => comment = v.trim().to_string(),
                "Exec" if exec.is_empty() => exec = strip_desktop_field_codes(v.trim()),
                "Categories" => cats = v.trim().to_string(),
                "NoDisplay" | "Hidden" if v.trim().eq_ignore_ascii_case("true") => hidden = true,
                _ => {}
            }
        }
    }
    if hidden || name.is_empty() || exec.is_empty() {
        return None;
    }
    Some((name, comment, exec, map_desktop_category(&cats)))
}

fn strip_desktop_field_codes(raw: &str) -> String {
    raw.split_whitespace()
        .filter(|tok| !tok.starts_with('%'))
        .collect::<Vec<_>>()
        .join(" ")
}

fn map_desktop_category(cats: &str) -> String {
    let low = cats.to_ascii_lowercase();
    if low.contains("office") {
        "Office & Productivity".into()
    } else if low.contains("graphics") || low.contains("3d") {
        "Design & 3D".into()
    } else if low.contains("audiovideo") || low.contains("audio") || low.contains("video") {
        "Audio & Video".into()
    } else if low.contains("development") {
        "Dev & Code".into()
    } else if low.contains("network") || low.contains("webbrowser") || low.contains("chat") {
        "Comms & Web".into()
    } else if low.contains("science") || low.contains("education") {
        "Science & Knowledge".into()
    } else {
        "Installed".into()
    }
}

/// Loads the curated OSS catalog from disk (`/opt/ce-os/cells/registry.oss-apps/catalog.json`)
/// or falls back to the embedded JSON so the Launchpad never opens empty.
pub fn load_oss_registry() -> Vec<CatalogEntryRaw> {
    let candidates = [
        std::env::var("CE_OSS_CATALOG_PATH").ok().map(PathBuf::from),
        Some(PathBuf::from("/opt/ce-os/cells/registry.oss-apps/catalog.json")),
    ];
    for c in candidates.into_iter().flatten() {
        if let Ok(raw) = fs::read_to_string(&c) {
            if let Ok(parsed) = serde_json::from_str::<CatalogFile>(&raw) {
                if !parsed.apps.is_empty() {
                    return parsed.apps;
                }
            }
        }
    }
    serde_json::from_str::<CatalogFile>(EMBEDDED_OSS_CATALOG_JSON)
        .map(|c| c.apps)
        .unwrap_or_default()
}

/// Loads ALL apps (curated OSS registry + installed `.desktop` local apps + local `.cell/` apps)
/// into one deduplicated, sorted list (Installed first, then preinstall/featured, then alphabetical).
pub fn load_unified_apps() -> Vec<UnifiedApp> {
    let mut by_id: BTreeMap<String, UnifiedApp> = BTreeMap::new();
    let mut claimed_desktops: HashSet<String> = HashSet::new();

    // 1. Scan installed .desktop files
    let desktop_dirs = [
        PathBuf::from("/usr/share/applications"),
        PathBuf::from("/usr/local/share/applications"),
        crate::theme::home_dir().join(".local/share/applications"),
    ];
    let mut installed_desktops: BTreeMap<String, (String, String, String, String)> = BTreeMap::new();
    for dir in desktop_dirs {
        if let Ok(rd) = fs::read_dir(&dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.extension().and_then(|e| e.to_str()) == Some("desktop") {
                    if let Some(fname) = p.file_name().and_then(|f| f.to_str()) {
                        if let Some(parsed) = parse_desktop_file(&p) {
                            installed_desktops.insert(fname.to_string(), parsed);
                        }
                    }
                }
            }
        }
    }

    // 2. Seed from curated 65+ OSS + ce-net catalog and detect live installation state
    for entry in load_oss_registry() {
        let mut is_installed = binary_exists_in_path(&entry.exec);
        for did in &entry.desktop_ids {
            if installed_desktops.contains_key(did) {
                is_installed = true;
                claimed_desktops.insert(did.clone());
            }
        }
        let source = if !entry.ce_uri.is_empty() || entry.category == "ce-net Cells" {
            AppSource::CeNetCell
        } else if is_installed {
            AppSource::InstalledLocal
        } else {
            AppSource::OssRegistry
        };
        by_id.insert(
            entry.id.clone(),
            UnifiedApp {
                id: entry.id,
                name: entry.name,
                subtitle: entry.tagline,
                category: entry.category,
                replaces: entry.replaces,
                license: entry.license,
                exec_cmd: entry.exec,
                apt_pkg: entry.apt_pkg,
                flatpak_id: entry.flatpak_id,
                ce_uri: entry.ce_uri,
                homepage: entry.homepage,
                installed: is_installed,
                preinstall: entry.preinstall,
                source,
            },
        );
    }

    // 3. Add any additional local installed .desktop apps not already represented in the curated catalog
    for (fname, (name, comment, exec, cat)) in installed_desktops {
        if claimed_desktops.contains(&fname) {
            continue;
        }
        let id = format!("local-{}", fname.trim_end_matches(".desktop"));
        by_id.entry(id.clone()).or_insert(UnifiedApp {
            id,
            name,
            subtitle: if comment.is_empty() {
                "Installed local application".into()
            } else {
                comment
            },
            category: cat,
            replaces: String::new(),
            license: "Local".into(),
            exec_cmd: exec,
            apt_pkg: String::new(),
            flatpak_id: String::new(),
            ce_uri: String::new(),
            homepage: String::new(),
            installed: true,
            preinstall: false,
            source: AppSource::InstalledLocal,
        });
    }

    // 4. Discover installed `/opt/ce-os/cells/*/.cell/dna.json` capabilities
    for cells_dir in [PathBuf::from("/opt/ce-os/cells")] {
        if let Ok(rd) = fs::read_dir(&cells_dir) {
            for ent in rd.flatten() {
                let dna = ent.path().join(".cell/dna.json");
                if let Ok(raw) = fs::read_to_string(&dna) {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                        let cid = v["name"]
                            .as_str()
                            .or_else(|| v["cell_id"].as_str())
                            .unwrap_or("")
                            .to_string();
                        if cid.is_empty() {
                            continue;
                        }
                        let key = format!("cell-{cid}");
                        if by_id.values().any(|a| a.ce_uri == v["ce_uri"].as_str().unwrap_or("__none__")) {
                            continue;
                        }
                        by_id.entry(key.clone()).or_insert(UnifiedApp {
                            id: key,
                            name: v["display_name"].as_str().unwrap_or(&cid).to_string(),
                            subtitle: format!(
                                "ce-net .cell/ capability ({})",
                                v["ce_uri"].as_str().unwrap_or(&cid)
                            ),
                            category: "ce-net Cells".into(),
                            replaces: String::new(),
                            license: v["license"].as_str().unwrap_or("MIT").to_string(),
                            exec_cmd: v["entrypoint"]
                                .as_str()
                                .map(ToString::to_string)
                                .unwrap_or_else(|| format!("/usr/local/bin/ce-cell-launch start {cid}")),
                            apt_pkg: String::new(),
                            flatpak_id: String::new(),
                            ce_uri: v["ce_uri"].as_str().unwrap_or("").to_string(),
                            homepage: "https://ce-net.com".into(),
                            installed: true,
                            preinstall: false,
                            source: AppSource::CeNetCell,
                        });
                    }
                }
            }
        }
    }

    let mut list: Vec<UnifiedApp> = by_id.into_values().collect();
    list.sort_by(|a, b| {
        b.installed
            .cmp(&a.installed)
            .then_with(|| b.preinstall.cmp(&a.preinstall))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    list
}

/// Filters unified apps by category and free-text query (matches name, replaces, category, subtitle, license, ce_uri).
pub fn filter_apps<'a>(apps: &'a [UnifiedApp], category: &str, query: &str) -> Vec<&'a UnifiedApp> {
    let q = query.trim().to_ascii_lowercase();
    apps.iter()
        .filter(|app| {
            let cat_ok = match category {
                "All" => true,
                "Installed" => app.installed,
                other => app.category.eq_ignore_ascii_case(other),
            };
            if !cat_ok {
                return false;
            }
            if q.is_empty() {
                return true;
            }
            app.name.to_ascii_lowercase().contains(&q)
                || app.subtitle.to_ascii_lowercase().contains(&q)
                || app.replaces.to_ascii_lowercase().contains(&q)
                || app.category.to_ascii_lowercase().contains(&q)
                || app.license.to_ascii_lowercase().contains(&q)
                || app.ce_uri.to_ascii_lowercase().contains(&q)
                || app.id.to_ascii_lowercase().contains(&q)
        })
        .collect()
}

/// Launches an installed local app or `ce-net` cell cleanly in the background.
pub fn launch_app(app: &UnifiedApp) -> Result<String, String> {
    let parts: Vec<&str> = app.exec_cmd.split_whitespace().collect();
    let Some((bin, args)) = parts.split_first() else {
        return Err(format!("No executable configured for {}", app.name));
    };
    Command::new(bin)
        .args(args)
        .spawn()
        .map_err(|e| format!("Failed to launch {}: {e}", app.name))?;
    Ok(format!("Launched {}", app.name))
}

/// Installs an open-source app via apt (with passwordless ce-approve/sudo) or flatpak cleanly.
pub fn install_app(app: &UnifiedApp) -> Result<String, String> {
    if !app.apt_pkg.trim().is_empty() {
        let pkg = app.apt_pkg.trim();
        // Strict package-name safety check (alphanumeric, +, -, .)
        if !pkg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            return Err(format!("Refused unsafe apt package name: {pkg}"));
        }
        let out = Command::new("sudo")
            .args(["-n", "apt-get", "install", "-y", pkg])
            .output()
            .map_err(|e| format!("apt-get launch error: {e}"))?;
        if out.status.success() {
            return Ok(format!("Installed {} via apt ({pkg})!", app.name));
        }
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if !app.flatpak_id.trim().is_empty() {
            let fp = app.flatpak_id.trim();
            if let Ok(fout) = Command::new("flatpak")
                .args(["install", "-y", "flathub", fp])
                .output()
            {
                if fout.status.success() {
                    return Ok(format!("Installed {} via Flatpak ({fp})!", app.name));
                }
            }
        }
        return Err(format!(
            "Install {} ({pkg}) needs apt/flathub network access: {}",
            app.name,
            err.lines().next().unwrap_or("offline")
        ));
    }
    if !app.flatpak_id.trim().is_empty() {
        let fp = app.flatpak_id.trim();
        let out = Command::new("flatpak")
            .args(["install", "-y", "flathub", fp])
            .output()
            .map_err(|e| format!("flatpak error: {e}"))?;
        if out.status.success() {
            return Ok(format!("Installed {} via Flatpak ({fp})!", app.name));
        }
        return Err(format!(
            "Flatpak install {} failed: {}",
            app.name,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    launch_app(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curated_oss_catalog_has_at_least_65_apps_and_required_flagships() {
        let raw = load_oss_registry();
        assert!(
            raw.len() >= 65,
            "expected >= 65 curated open-source apps, got {}",
            raw.len()
        );
        let ids: HashSet<&str> = raw.iter().map(|a| a.id.as_str()).collect();
        for required in [
            "libreoffice-writer",
            "libreoffice-calc",
            "libreoffice-impress",
            "onlyoffice",
            "gimp",
            "inkscape",
            "krita",
            "blender",
            "freecad",
            "kicad",
            "darktable",
            "audacity",
            "obs-studio",
            "kdenlive",
            "vscodium",
            "godot",
            "penpot",
            "thunderbird",
            "calibre",
            "zotero",
            "kiwix",
            "qbittorrent",
            "vlc",
            "ce-ai-openclaw",
        ] {
            assert!(ids.contains(required), "missing required app: {required}");
        }
    }

    #[test]
    fn windows_friendly_search_finds_office_photo_and_torrents() {
        let apps = load_unified_apps();
        assert!(filter_apps(&apps, "All", "Word").iter().any(|a| a.id == "libreoffice-writer"));
        assert!(filter_apps(&apps, "All", "Photoshop").iter().any(|a| a.id == "gimp"));
        assert!(filter_apps(&apps, "All", "Torrents").iter().any(|a| a.id == "qbittorrent"));
        assert!(filter_apps(&apps, "All", "Wikipedia").iter().any(|a| a.id == "kiwix"));
    }
}
