//! Windows-11 Light-Theme + ce-net Digital Twin theme engine for `ce-launchpad` (Light default + Dark toggle).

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

    /// Windows-11 Light Fluent Mica palette blended with ce-net digital twin accents.
    pub fn to_iced_theme(self) -> Theme {
        match self {
            ThemeMode::Light => Theme::custom(
                "CE-Win11-Daylight".to_string(),
                Palette {
                    background: Color::from_rgb8(0xF3, 0xF5, 0xF8),
                    text: Color::from_rgb8(0x14, 0x19, 0x1F),
                    primary: Color::from_rgb8(0x00, 0x67, 0xC0),
                    success: Color::from_rgb8(0x1E, 0x7A, 0x3D),
                    danger: Color::from_rgb8(0xC4, 0x2B, 0x1C),
                },
            ),
            ThemeMode::Dark => Theme::custom(
                "CE-Observatory".to_string(),
                Palette {
                    background: Color::from_rgb8(0x0B, 0x0E, 0x11),
                    text: Color::from_rgb8(0xF2, 0xF4, 0xF7),
                    primary: Color::from_rgb8(0x4C, 0xC2, 0xFF),
                    success: Color::from_rgb8(0x6C, 0xCB, 0x5F),
                    danger: Color::from_rgb8(0xFF, 0x6B, 0x6B),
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
