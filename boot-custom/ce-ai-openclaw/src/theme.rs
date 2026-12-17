//! OS-wide Light/Dark theme sync (Default: Light / CE-Daylight) for `ce-ai-openclaw`.

use iced::{theme::Palette, Color, Theme};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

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
                    background: Color::from_rgb8(0x09, 0x0B, 0x0A),
                    text: Color::from_rgb8(0xF2, 0xF3, 0xEF),
                    primary: Color::from_rgb8(0xF5, 0xA5, 0x24),
                    success: Color::from_rgb8(0x6E, 0xD1, 0x7A),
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

/// Loads OS theme mode. Always defaults to Light (`CE-Daylight`).
pub fn load_os_theme() -> ThemeMode {
    for p in [theme_file_path(), PathBuf::from("/etc/ce-os/theme.json")] {
        if let Ok(raw) = fs::read_to_string(&p) {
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
    }
    if let Ok(raw) = fs::read_to_string(cosmic_is_dark_path()) {
        if raw.trim().eq_ignore_ascii_case("true") {
            return ThemeMode::Dark;
        }
    }
    ThemeMode::Light
}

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
    let cp = cosmic_is_dark_path();
    if let Some(par) = cp.parent() {
        let _ = fs::create_dir_all(par);
    }
    let _ = fs::write(&cp, if is_dark { "true\n" } else { "false\n" });

    if notify_desktop {
        let mode_s = mode.as_str().to_string();
        std::thread::spawn(move || {
            let _ = Command::new("/usr/local/bin/ce-theme")
                .args(["set", &mode_s])
                .output();
        });
    }
}

pub fn load_account_id() -> String {
    for p in [
        home_dir().join(".config/ce-os/account.json"),
        PathBuf::from("/etc/ce-os/identity/node.json"),
    ] {
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                for key in ["account_id", "node_id", "handle", "name"] {
                    if let Some(s) = v[key].as_str() {
                        if !s.trim().is_empty() {
                            return s.trim().to_string();
                        }
                    }
                }
            }
        }
    }
    let user = std::env::var("USER").unwrap_or_else(|_| "member".into());
    format!("ce-{user}")
}
