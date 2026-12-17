//! Shared OS Light/Dark Theme Engine for `ce-ops` (Default: Light Theme / CE-Daylight).
//! Reads and writes `~/.config/ce-os/theme.json` (fallback `/etc/ce-os/theme.json`) and invokes
//! `/usr/local/bin/ce-theme set <light|dark>` so desktop + all native apps switch together.

use eframe::egui;
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static DARK_MODE: AtomicBool = AtomicBool::new(false); // FALSE = Light Theme Default!

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
}

pub fn theme_file_path() -> PathBuf {
    if let Ok(dir) = std::env::var("CE_OS_CONFIG_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir).join("theme.json");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/defab".into());
    PathBuf::from(home).join(".config/ce-os/theme.json")
}

pub fn load_os_theme() -> ThemeMode {
    let candidates = [theme_file_path(), PathBuf::from("/etc/ce-os/theme.json")];
    for p in candidates {
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(m) = v["mode"].as_str() {
                    if m.eq_ignore_ascii_case("dark") {
                        DARK_MODE.store(true, Ordering::Relaxed);
                        return ThemeMode::Dark;
                    }
                    if m.eq_ignore_ascii_case("light") {
                        DARK_MODE.store(false, Ordering::Relaxed);
                        return ThemeMode::Light;
                    }
                }
            }
        }
    }
    DARK_MODE.store(false, Ordering::Relaxed);
    ThemeMode::Light
}

pub fn save_os_theme(mode: ThemeMode, notify_desktop: bool) {
    DARK_MODE.store(mode.is_dark(), Ordering::Relaxed);
    let path = theme_file_path();
    if let Some(par) = path.parent() {
        let _ = fs::create_dir_all(par);
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let gtk_theme = if mode.is_dark() { "CE-Observatory" } else { "CE-Daylight" };
    let payload = json!({
        "schema": "ce-os/theme@1",
        "mode": mode.as_str(),
        "gtk_theme": gtk_theme,
        "xfwm_theme": gtk_theme,
        "updated_unix": now,
    });
    let tmp = path.with_extension("json.tmp");
    if fs::write(&tmp, serde_json::to_string_pretty(&payload).unwrap_or_default() + "\n").is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
    if notify_desktop {
        let mode_s = mode.as_str().to_string();
        std::thread::spawn(move || {
            let _ = Command::new("/usr/local/bin/ce-theme")
                .args(["set", &mode_s])
                .output();
        });
    }
}

pub fn is_dark() -> bool {
    DARK_MODE.load(Ordering::Relaxed)
}

pub fn bg_ground() -> egui::Color32 {
    if is_dark() { egui::Color32::from_rgb(7, 8, 7) } else { egui::Color32::from_rgb(246, 248, 245) }
}
pub fn bg_rail() -> egui::Color32 {
    if is_dark() { egui::Color32::from_rgb(11, 13, 11) } else { egui::Color32::from_rgb(255, 255, 255) }
}
pub fn bg_panel() -> egui::Color32 {
    if is_dark() { egui::Color32::from_rgb(15, 18, 15) } else { egui::Color32::from_rgb(255, 255, 255) }
}
pub fn bg_card() -> egui::Color32 {
    if is_dark() { egui::Color32::from_rgb(21, 25, 21) } else { egui::Color32::from_rgb(240, 243, 238) }
}
pub fn border() -> egui::Color32 {
    if is_dark() { egui::Color32::from_rgb(39, 46, 40) } else { egui::Color32::from_rgb(210, 218, 208) }
}
pub fn ink() -> egui::Color32 {
    if is_dark() { egui::Color32::from_rgb(240, 242, 237) } else { egui::Color32::from_rgb(20, 25, 21) }
}
pub fn ink_dim() -> egui::Color32 {
    if is_dark() { egui::Color32::from_rgb(142, 150, 140) } else { egui::Color32::from_rgb(98, 108, 99) }
}
pub fn on_accent() -> egui::Color32 {
    if is_dark() { egui::Color32::from_rgb(7, 8, 7) } else { egui::Color32::from_rgb(255, 255, 255) }
}
pub fn amber() -> egui::Color32 {
    if is_dark() { egui::Color32::from_rgb(245, 165, 36) } else { egui::Color32::from_rgb(186, 108, 6) }
}
pub fn emerald() -> egui::Color32 {
    if is_dark() { egui::Color32::from_rgb(122, 209, 107) } else { egui::Color32::from_rgb(24, 134, 68) }
}
pub fn cyan() -> egui::Color32 {
    if is_dark() { egui::Color32::from_rgb(92, 198, 224) } else { egui::Color32::from_rgb(14, 116, 144) }
}
pub fn coral() -> egui::Color32 {
    if is_dark() { egui::Color32::from_rgb(235, 112, 86) } else { egui::Color32::from_rgb(198, 52, 42) }
}
pub fn purple() -> egui::Color32 {
    if is_dark() { egui::Color32::from_rgb(186, 142, 245) } else { egui::Color32::from_rgb(109, 40, 217) }
}

pub fn apply_visuals(ctx: &egui::Context, mode: ThemeMode) {
    DARK_MODE.store(mode.is_dark(), Ordering::Relaxed);
    let mut visuals = if mode.is_dark() {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = bg_ground();
    visuals.window_fill = bg_panel();
    visuals.extreme_bg_color = bg_rail();
    visuals.faint_bg_color = bg_card();
    visuals.widgets.noninteractive.bg_fill = bg_card();
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, ink());
    visuals.widgets.inactive.bg_fill = bg_card();
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, ink());
    visuals.widgets.hovered.bg_fill = if mode.is_dark() {
        egui::Color32::from_rgb(32, 28, 18)
    } else {
        egui::Color32::from_rgb(254, 243, 220)
    };
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0_f32, amber());
    visuals.window_stroke = egui::Stroke::new(1.0_f32, border());
    ctx.set_visuals(visuals);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_light_and_persists_toggle() {
        let tmp = std::env::temp_dir().join(format!("ce-ops-theme-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        std::env::set_var("CE_OS_CONFIG_DIR", &tmp);
        assert_eq!(load_os_theme(), ThemeMode::Light);
        save_os_theme(ThemeMode::Dark, false);
        assert_eq!(load_os_theme(), ThemeMode::Dark);
        save_os_theme(ThemeMode::Light, false);
        assert_eq!(load_os_theme(), ThemeMode::Light);
        let _ = fs::remove_dir_all(&tmp);
    }
}
