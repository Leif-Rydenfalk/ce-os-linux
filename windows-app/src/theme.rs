//! Win11 Fluent Light-Theme + ce-net Digital Twin design tokens & persistent theme state.
//!
//! Default is strictly Light (`Win11 Fluent Light · ce-net Daylight`) with instant Light/Dark toggle.

#[cfg(feature = "gui")]
use iced::widget::container;
#[cfg(feature = "gui")]
use iced::{theme::Palette, Background, Border, Color, Shadow, Theme, Vector};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::path::PathBuf;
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

    #[cfg(feature = "gui")]
    pub fn to_iced_theme(self) -> Theme {
        match self {
            ThemeMode::Light => Theme::custom(
                "ce-os-fluent-light".to_string(),
                Palette {
                    background: Color::from_rgb8(0xF3, 0xF6, 0xF4),
                    text: Color::from_rgb8(0x14, 0x19, 0x15),
                    primary: Color::from_rgb8(0xC4, 0x76, 0x08),
                    success: Color::from_rgb8(0x1E, 0x7E, 0x45),
                    danger: Color::from_rgb8(0xC4, 0x2B, 0x1C),
                },
            ),
            ThemeMode::Dark => Theme::custom(
                "ce-os-observatory-dark".to_string(),
                Palette {
                    background: Color::from_rgb8(0x0C, 0x10, 0x0E),
                    text: Color::from_rgb8(0xF2, 0xF4, 0xF1),
                    primary: Color::from_rgb8(0xF5, 0xA5, 0x24),
                    success: Color::from_rgb8(0x6C, 0xD4, 0x7E),
                    danger: Color::from_rgb8(0xEF, 0x53, 0x50),
                },
            ),
        }
    }
}

/// Fluent surface palette derived from the active ThemeMode.
#[cfg(feature = "gui")]
#[derive(Clone, Copy, Debug)]
pub struct FluentColors {
    pub canvas: Color,
    pub surface: Color,
    pub surface_alt: Color,
    pub border: Color,
    pub ink: Color,
    pub muted: Color,
    pub accent: Color,
    pub accent_soft: Color,
    pub success: Color,
    pub success_soft: Color,
    pub danger: Color,
    pub danger_soft: Color,
}

#[cfg(feature = "gui")]
impl FluentColors {
    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self {
                canvas: Color::from_rgb8(0xF3, 0xF6, 0xF4),
                surface: Color::from_rgb8(0xFF, 0xFF, 0xFF),
                surface_alt: Color::from_rgb8(0xEC, 0xF1, 0xEE),
                border: Color::from_rgb8(0xDC, 0xE2, 0xDF),
                ink: Color::from_rgb8(0x14, 0x19, 0x15),
                muted: Color::from_rgb8(0x52, 0x60, 0x58),
                accent: Color::from_rgb8(0xC4, 0x76, 0x08),
                accent_soft: Color::from_rgb8(0xFD, 0xF2, 0xE1),
                success: Color::from_rgb8(0x1E, 0x7E, 0x45),
                success_soft: Color::from_rgb8(0xE6, 0xF5, 0xEC),
                danger: Color::from_rgb8(0xC4, 0x2B, 0x1C),
                danger_soft: Color::from_rgb8(0xFD, 0xEC, 0xEA),
            },
            ThemeMode::Dark => Self {
                canvas: Color::from_rgb8(0x0C, 0x10, 0x0E),
                surface: Color::from_rgb8(0x16, 0x1C, 0x18),
                surface_alt: Color::from_rgb8(0x1E, 0x26, 0x21),
                border: Color::from_rgb8(0x2D, 0x38, 0x31),
                ink: Color::from_rgb8(0xF2, 0xF4, 0xF1),
                muted: Color::from_rgb8(0x9C, 0xAB, 0xA2),
                accent: Color::from_rgb8(0xF5, 0xA5, 0x24),
                accent_soft: Color::from_rgb8(0x31, 0x24, 0x0E),
                success: Color::from_rgb8(0x6C, 0xD4, 0x7E),
                success_soft: Color::from_rgb8(0x14, 0x2B, 0x1B),
                danger: Color::from_rgb8(0xEF, 0x53, 0x50),
                danger_soft: Color::from_rgb8(0x33, 0x17, 0x17),
            },
        }
    }
}

#[cfg(feature = "gui")]
pub fn card_style(mode: ThemeMode) -> container::Style {
    let c = FluentColors::for_mode(mode);
    container::Style {
        background: Some(Background::Color(c.surface)),
        border: Border {
            color: c.border,
            width: 1.0,
            radius: 10.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, if mode.is_dark() { 0.35 } else { 0.05 }),
            offset: Vector::new(0.0, 2.0),
            blur_radius: 8.0,
        },
        text_color: Some(c.ink),
    }
}

#[cfg(feature = "gui")]
pub fn subtle_card_style(mode: ThemeMode) -> container::Style {
    let c = FluentColors::for_mode(mode);
    container::Style {
        background: Some(Background::Color(c.surface_alt)),
        border: Border {
            color: c.border,
            width: 1.0,
            radius: 8.0.into(),
        },
        shadow: Shadow::default(),
        text_color: Some(c.ink),
    }
}

#[cfg(feature = "gui")]
pub fn island_style(mode: ThemeMode, heavy_compute: bool) -> container::Style {
    let c = FluentColors::for_mode(mode);
    container::Style {
        background: Some(Background::Color(c.surface)),
        border: Border {
            color: if heavy_compute { c.accent } else { c.border },
            width: if heavy_compute { 2.0 } else { 1.0 },
            radius: 14.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, if mode.is_dark() { 0.45 } else { 0.14 }),
            offset: Vector::new(0.0, 4.0),
            blur_radius: 14.0,
        },
        text_color: Some(c.ink),
    }
}

#[cfg(feature = "gui")]
pub fn badge_style(bg: Color, fg: Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 999.0.into(),
        },
        shadow: Shadow::default(),
        text_color: Some(fg),
    }
}

/// Cross-platform user home directory (respects USERPROFILE on Windows and HOME on Unix).
pub fn home_dir() -> PathBuf {
    if let Ok(over) = std::env::var("CE_NET_HOME_OVERRIDE") {
        if !over.trim().is_empty() {
            return PathBuf::from(over);
        }
    }
    if let Ok(up) = std::env::var("USERPROFILE") {
        if !up.trim().is_empty() {
            return PathBuf::from(up);
        }
    }
    if let Ok(h) = std::env::var("HOME") {
        if !h.trim().is_empty() {
            return PathBuf::from(h);
        }
    }
    std::env::temp_dir().join("ce-os-home")
}

/// Canonical ~/.ce-net directory.
pub fn ce_net_home() -> PathBuf {
    if let Ok(dir) = std::env::var("CE_NET_HOME") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    home_dir().join(".ce-net")
}

/// Canonical config dir for ce-os-windows (%APPDATA%\ce-os on Windows or ~/.config/ce-os on Unix).
pub fn ce_os_config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("CE_OS_CONFIG_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.trim().is_empty() {
                return PathBuf::from(appdata).join("ce-os");
            }
        }
    }
    home_dir().join(".config").join("ce-os")
}

pub fn theme_file_path() -> PathBuf {
    ce_os_config_dir().join("theme.json")
}

/// Loads persisted theme mode. Default is strictly Win11 Fluent Light (`ThemeMode::Light`).
pub fn load_theme() -> ThemeMode {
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
    ThemeMode::Light
}

/// Persists Light/Dark mode atomically to `theme.json`.
pub fn save_theme(mode: ThemeMode) -> Result<(), String> {
    let path = theme_file_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create theme dir: {e}"))?;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let payload = json!({
        "schema": "ce-os/theme@1",
        "mode": mode.as_str(),
        "fluent_light_default": !mode.is_dark(),
        "updated_unix": now,
    });
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_string_pretty(&payload).unwrap_or_default() + "\n";
    fs::write(&tmp, body).map_err(|e| format!("write temp theme: {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("rename theme: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fluent_light_is_default_and_roundtrips() {
        let dir = std::env::temp_dir().join(format!("ce-win-theme-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        std::env::set_var("CE_OS_CONFIG_DIR", &dir);
        assert_eq!(load_theme(), ThemeMode::Light);
        save_theme(ThemeMode::Dark).expect("save dark");
        assert_eq!(load_theme(), ThemeMode::Dark);
        save_theme(ThemeMode::Light).expect("save light");
        assert_eq!(load_theme(), ThemeMode::Light);
        std::env::remove_var("CE_OS_CONFIG_DIR");
        let _ = fs::remove_dir_all(&dir);
    }
}
