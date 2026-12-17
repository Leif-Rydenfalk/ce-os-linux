//! Open-Source Windows App Store powered by `winget` + `ce-net` catalog.
//!
//! Ships curated open-source productivity, creative, media, and dev tools:
//! LibreOffice, GIMP, Inkscape, Krita, qBittorrent, VLC, VSCodium.
//!
//! Security: strict allowlist of canonical winget IDs + direct argv execution (zero shell injection!).

use serde::{Deserialize, Serialize};
use std::process::Command;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstallState {
    Unknown,
    Installed,
    NotInstalled,
    Installing,
    Failed(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WindowsAppEntry {
    pub slug: String,
    pub name: String,
    pub category: String,
    pub winget_id: String,
    pub ce_uri: String,
    pub license: String,
    pub summary: String,
    pub state: InstallState,
}

pub fn curated_catalog() -> Vec<WindowsAppEntry> {
    vec![
        WindowsAppEntry {
            slug: "libreoffice".into(),
            name: "LibreOffice".into(),
            category: "Office & Docs".into(),
            winget_id: "TheDocumentFoundation.LibreOffice".into(),
            ce_uri: "ce://market/win/libreoffice".into(),
            license: "MPL-2.0".into(),
            summary: "Full open-source office suite (Writer, Calc, Impress) — zero subscription.".into(),
            state: InstallState::Unknown,
        },
        WindowsAppEntry {
            slug: "gimp".into(),
            name: "GIMP".into(),
            category: "Graphics & Photo".into(),
            winget_id: "GIMP.GIMP".into(),
            ce_uri: "ce://market/win/gimp".into(),
            license: "GPL-3.0".into(),
            summary: "GNU Image Manipulation Program for photo editing, retouching, and design.".into(),
            state: InstallState::Unknown,
        },
        WindowsAppEntry {
            slug: "inkscape".into(),
            name: "Inkscape".into(),
            category: "Vector & CAD".into(),
            winget_id: "Inkscape.Inkscape".into(),
            ce_uri: "ce://market/win/inkscape".into(),
            license: "GPL-3.0".into(),
            summary: "Professional SVG vector graphics editor for logos, diagrams, and laser/CNC prep.".into(),
            state: InstallState::Unknown,
        },
        WindowsAppEntry {
            slug: "krita".into(),
            name: "Krita".into(),
            category: "Digital Painting".into(),
            winget_id: "KDE.Krita".into(),
            ce_uri: "ce://market/win/krita".into(),
            license: "GPL-3.0".into(),
            summary: "Open-source digital painting, illustration, and 2D animation studio.".into(),
            state: InstallState::Unknown,
        },
        WindowsAppEntry {
            slug: "qbittorrent".into(),
            name: "qBittorrent".into(),
            category: "P2P & Mesh Files".into(),
            winget_id: "qBittorrent.qBittorrent".into(),
            ce_uri: "ce://market/win/qbittorrent".into(),
            license: "GPL-2.0".into(),
            summary: "Fast, ad-free open-source BitTorrent client for large datasets & OS images.".into(),
            state: InstallState::Unknown,
        },
        WindowsAppEntry {
            slug: "vlc".into(),
            name: "VLC Media Player".into(),
            category: "Video & Audio".into(),
            winget_id: "VideoLAN.VLC".into(),
            ce_uri: "ce://market/win/vlc".into(),
            license: "GPL-2.0".into(),
            summary: "Universal open-source media player supporting every audio/video codec offline.".into(),
            state: InstallState::Unknown,
        },
        WindowsAppEntry {
            slug: "vscodium".into(),
            name: "VSCodium".into(),
            category: "Code & AI".into(),
            winget_id: "VSCodium.VSCodium".into(),
            ce_uri: "ce://market/win/vscodium".into(),
            license: "MIT".into(),
            summary: "Telemetry-free open-source VS Code binary ready for local & mesh AI coding.".into(),
            state: InstallState::Unknown,
        },
    ]
}

/// Validates a winget ID strictly against safe characters and curated catalog allowlist.
pub fn validate_winget_id(id: &str) -> Result<&str, String> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
    {
        return Err(format!("Unsafe winget package ID rejected: {id}"));
    }
    let allowed = curated_catalog().iter().any(|e| e.winget_id == trimmed);
    if !allowed {
        return Err(format!("Package ID '{trimmed}' is not in the curated ce-net open-source catalog"));
    }
    Ok(trimmed)
}

/// Builds the exact non-interactive argv for `winget install`.
pub fn build_winget_install_args(winget_id: &str) -> Result<Vec<String>, String> {
    let id = validate_winget_id(winget_id)?;
    Ok(vec![
        "install".into(),
        "--id".into(),
        id.into(),
        "--exact".into(),
        "--silent".into(),
        "--accept-package-agreements".into(),
        "--accept-source-agreements".into(),
    ])
}

/// Probes whether `winget` is available and checks installed status for catalog apps.
pub fn refresh_installed_states(catalog: &mut [WindowsAppEntry]) -> bool {
    let winget_ok = Command::new("winget")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    if !winget_ok {
        return false;
    }

    let list_out = Command::new("winget")
        .args(["list", "--accept-source-agreements"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();

    for app in catalog.iter_mut() {
        if list_out.contains(&app.winget_id) {
            app.state = InstallState::Installed;
        } else {
            app.state = InstallState::NotInstalled;
        }
    }
    true
}

/// Installs an allowlisted open-source app via `winget` using direct argv (no shell).
pub fn install_app_via_winget(winget_id: &str) -> Result<String, String> {
    let args = build_winget_install_args(winget_id)?;
    let out = Command::new("winget")
        .args(&args)
        .output()
        .map_err(|e| format!("winget is unavailable on this host ({e}); install Windows App Installer from Microsoft Store"))?;

    if out.status.success() {
        Ok(format!("Installed {winget_id} via winget"))
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        Err(format!("winget exited {:?}: {detail}", out.status.code()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_contains_all_seven_required_open_source_apps() {
        let cat = curated_catalog();
        let names: Vec<&str> = cat.iter().map(|a| a.slug.as_str()).collect();
        for req in ["libreoffice", "gimp", "inkscape", "krita", "qbittorrent", "vlc", "vscodium"] {
            assert!(names.contains(&req), "missing required app {req}");
        }
    }

    #[test]
    fn winget_validator_allows_catalog_and_rejects_injections() {
        let args = build_winget_install_args("VSCodium.VSCodium").expect("valid");
        assert!(args.contains(&"--exact".to_string()));
        assert!(args.contains(&"VSCodium.VSCodium".to_string()));

        assert!(build_winget_install_args("VSCodium.VSCodium; calc.exe").is_err());
        assert!(build_winget_install_args("Arbitrary.UntrustedPkg").is_err());
        assert!(build_winget_install_args("").is_err());
    }
}
