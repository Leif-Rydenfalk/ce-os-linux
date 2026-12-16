//! [neon] author: neon
//! Canonical CE-Net / Foreman / Digital-Twin Dark Observatory Design Tokens.
//!
//! Single source of truth mirrored from `https://design.ce-net.com/v1/tokens.css`
//! and exported to `tokens/ce-os-observatory.json` so `wayland-shell`,
//! `ce-orch-craft` (CE Orchestrator), `launchpad`, `work-show`, `live-shop`
//! (`ce://market`), and CE Browser share the exact same tokens.

use crate::skin::OsSkin;
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub const CANONICAL_TOKENS_CSS_URL: &str = "https://design.ce-net.com/v1/tokens.css";
pub const CANONICAL_TOKEN_SCHEMA: &str = "ce.design.tokens/v1";
pub const CANONICAL_SKIN_ID: &str = "foreman-observatory";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThemePaletteTokens {
    pub color_scheme: String,
    pub ground: String,
    pub surface: String,
    pub well: String,
    pub raise: String,
    pub panel: String,
    pub ink: String,
    pub ink_2: String,
    pub ink_3: String,
    pub line: String,
    pub line_2: String,
    pub hover: String,
    pub press: String,
    pub acc: String,
    pub acc_hi: String,
    pub acc_ink: String,
    pub acc_soft: String,
    pub live: String,
    pub ok: String,
    pub warn: String,
    pub bad: String,
    pub chart: Vec<String>,
    pub theme_color: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TypographyTokens {
    pub display: String,
    pub body: String,
    pub mono: String,
    pub display_stack: String,
    pub body_stack: String,
    pub mono_stack: String,
    pub sizes_px: BTreeMap<String, String>,
    pub tracking: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShapeTokens {
    pub radius_card_px: u32,
    pub radius_button_px: u32,
    pub radius_pill_px: u32,
    pub corner_tick_px: u32,
    pub border_width_px: u32,
    pub rail_width_px: u32,
    pub blur_px: u32,
    pub space_base_px: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MotionTokens {
    pub ease: String,
    pub fast_ms: u32,
    pub mid_ms: u32,
    pub slow_ms: u32,
    pub bounce: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProductAccentToken {
    pub name: String,
    pub dark_acc: String,
    pub light_acc: String,
    pub ramp: [String; 4],
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkinCatalogEntry {
    pub id: String,
    pub name: String,
    pub default: bool,
    pub chrome_style: String,
    pub compositor: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ObservatoryTokens {
    pub schema: String,
    pub version: String,
    pub author: String,
    pub source_css: String,
    pub default_theme: String,
    pub default_skin: String,
    pub storage_key: String,
    pub consumers: Vec<String>,
    pub dark: ThemePaletteTokens,
    pub light: ThemePaletteTokens,
    pub typography: TypographyTokens,
    pub shape: ShapeTokens,
    pub motion: MotionTokens,
    pub products: BTreeMap<String, ProductAccentToken>,
    pub hot_switchable_skins: Vec<SkinCatalogEntry>,
}

impl ObservatoryTokens {
    /// Build the canonical CE-Net Dark Observatory token specification matching
    /// `https://design.ce-net.com/v1/tokens.css` 1:1.
    pub fn canonical() -> Self {
        let mut sizes_px = BTreeMap::new();
        sizes_px.insert("2xs".into(), "9.5px".into());
        sizes_px.insert("xs".into(), "10.5px".into());
        sizes_px.insert("sm".into(), "12px".into());
        sizes_px.insert("md".into(), "13px".into());
        sizes_px.insert("base".into(), "15px".into());
        sizes_px.insert("num".into(), "21px".into());
        sizes_px.insert("xl".into(), "clamp(19px,2.4vw,27px)".into());
        sizes_px.insert("2xl".into(), "clamp(26px,3.4vw,40px)".into());
        sizes_px.insert("3xl".into(), "clamp(32px,4.4vw,56px)".into());

        let mut tracking = BTreeMap::new();
        tracking.insert("label".into(), ".12em".into());
        tracking.insert("crumb".into(), ".18em".into());
        tracking.insert("disp".into(), ".06em".into());

        let mut products = BTreeMap::new();
        products.insert(
            "foreman".into(),
            ProductAccentToken {
                name: "Foreman".into(),
                dark_acc: "#e3b866".into(),
                light_acc: "#a3741f".into(),
                ramp: [
                    "#e3b866".into(),
                    "#c9963f".into(),
                    "#a3741f".into(),
                    "#7f5914".into(),
                ],
            },
        );
        products.insert(
            "ocean".into(),
            ProductAccentToken {
                name: "Ocean".into(),
                dark_acc: "#7ab2a0".into(),
                light_acc: "#3c7378".into(),
                ramp: [
                    "#7ab2a0".into(),
                    "#5a968c".into(),
                    "#3c7378".into(),
                    "#2c5a5e".into(),
                ],
            },
        );
        products.insert(
            "trana".into(),
            ProductAccentToken {
                name: "Trana".into(),
                dark_acc: "#eba48c".into(),
                light_acc: "#ab5945".into(),
                ramp: [
                    "#eba48c".into(),
                    "#d27c63".into(),
                    "#ab5945".into(),
                    "#874233".into(),
                ],
            },
        );
        products.insert(
            "fleet".into(),
            ProductAccentToken {
                name: "Fleet".into(),
                dark_acc: "#ab9fd8".into(),
                light_acc: "#65559d".into(),
                ramp: [
                    "#ab9fd8".into(),
                    "#8878c0".into(),
                    "#65559d".into(),
                    "#4b3e7c".into(),
                ],
            },
        );
        products.insert(
            "drive".into(),
            ProductAccentToken {
                name: "Drive".into(),
                dark_acc: "#8fb1dd".into(),
                light_acc: "#4a6ea4".into(),
                ramp: [
                    "#8fb1dd".into(),
                    "#6a8fc5".into(),
                    "#4a6ea4".into(),
                    "#365383".into(),
                ],
            },
        );

        let hot_switchable_skins = vec![
            SkinCatalogEntry {
                id: "foreman-observatory".into(),
                name: "Foreman Observatory".into(),
                default: true,
                chrome_style: "left-rail".into(),
                compositor: "niri".into(),
            },
            SkinCatalogEntry {
                id: "obsidian-glass".into(),
                name: "Obsidian Glass".into(),
                default: false,
                chrome_style: "top-island".into(),
                compositor: "niri".into(),
            },
            SkinCatalogEntry {
                id: "nairobi-solar".into(),
                name: "Nairobi Solar".into(),
                default: false,
                chrome_style: "bottom-dock".into(),
                compositor: "cosmic-comp".into(),
            },
            SkinCatalogEntry {
                id: "nordic-mono".into(),
                name: "Nordic Mono".into(),
                default: false,
                chrome_style: "left-rail".into(),
                compositor: "niri".into(),
            },
            SkinCatalogEntry {
                id: "defab-tactical".into(),
                name: "DeFab Tactical".into(),
                default: false,
                chrome_style: "minimal-hud".into(),
                compositor: "niri".into(),
            },
            SkinCatalogEntry {
                id: "shop-host".into(),
                name: "Shop Host".into(),
                default: false,
                chrome_style: "bottom-dock".into(),
                compositor: "cosmic-comp".into(),
            },
            SkinCatalogEntry {
                id: "school-studio".into(),
                name: "School Studio".into(),
                default: false,
                chrome_style: "top-island".into(),
                compositor: "niri".into(),
            },
        ];

        Self {
            schema: CANONICAL_TOKEN_SCHEMA.into(),
            version: "1.0.0".into(),
            author: "neon".into(),
            source_css: CANONICAL_TOKENS_CSS_URL.into(),
            default_theme: "dark".into(),
            default_skin: CANONICAL_SKIN_ID.into(),
            storage_key: "ce-theme".into(),
            consumers: vec![
                "wayland-shell".into(),
                "ce-orch-craft".into(),
                "launchpad".into(),
                "work-show".into(),
                "live-shop".into(),
                "ce-browser".into(),
            ],
            dark: ThemePaletteTokens {
                color_scheme: "dark".into(),
                ground: "#070807".into(),
                surface: "#0d0f0d".into(),
                well: "#141614".into(),
                raise: "#1c1f1c".into(),
                panel: "rgba(10,12,10,.78)".into(),
                ink: "#f2f3ef".into(),
                ink_2: "#8a8f87".into(),
                ink_3: "#5d625b".into(),
                line: "rgba(255,255,255,.10)".into(),
                line_2: "rgba(255,255,255,.14)".into(),
                hover: "rgba(255,255,255,.04)".into(),
                press: "rgba(255,255,255,.08)".into(),
                acc: "#f5a524".into(),
                acc_hi: "#ffc35a".into(),
                acc_ink: "#130d00".into(),
                acc_soft: "rgba(245,165,36,.14)".into(),
                live: "#9bd16b".into(),
                ok: "#9bd16b".into(),
                warn: "#ffc35a".into(),
                bad: "#ef4444".into(),
                chart: vec![
                    "#f5a524".into(),
                    "#7ab2a0".into(),
                    "#ab9fd8".into(),
                    "#8fb1dd".into(),
                ],
                theme_color: "#070807".into(),
            },
            light: ThemePaletteTokens {
                color_scheme: "light".into(),
                ground: "#f2f2ee".into(),
                surface: "#ffffff".into(),
                well: "#e8e8e3".into(),
                raise: "#f7f7f4".into(),
                panel: "rgba(255,255,255,.82)".into(),
                ink: "#0d0f0d".into(),
                ink_2: "#5d625b".into(),
                ink_3: "#8a8f87".into(),
                line: "rgba(13,15,13,.12)".into(),
                line_2: "rgba(13,15,13,.20)".into(),
                hover: "rgba(13,15,13,.04)".into(),
                press: "rgba(13,15,13,.07)".into(),
                acc: "#b8730a".into(),
                acc_hi: "#d98a10".into(),
                acc_ink: "#ffffff".into(),
                acc_soft: "rgba(184,115,10,.12)".into(),
                live: "#3f8f2a".into(),
                ok: "#3f8f2a".into(),
                warn: "#b8730a".into(),
                bad: "#dc2626".into(),
                chart: vec![
                    "#b8730a".into(),
                    "#3c7378".into(),
                    "#65559d".into(),
                    "#4a6ea4".into(),
                ],
                theme_color: "#f2f2ee".into(),
            },
            typography: TypographyTokens {
                display: "Michroma".into(),
                body: "Geist".into(),
                mono: "JetBrains Mono".into(),
                display_stack: "Michroma,Orbitron,system-ui,sans-serif".into(),
                body_stack: "Geist,Inter,system-ui,-apple-system,sans-serif".into(),
                mono_stack: "\"JetBrains Mono\",\"Geist Mono\",ui-monospace,SFMono-Regular,Menlo,monospace".into(),
                sizes_px,
                tracking,
            },
            shape: ShapeTokens {
                radius_card_px: 3,
                radius_button_px: 2,
                radius_pill_px: 2,
                corner_tick_px: 8,
                border_width_px: 1,
                rail_width_px: 64,
                blur_px: 10,
                space_base_px: 4,
            },
            motion: MotionTokens {
                ease: "cubic-bezier(.2,.7,.1,1)".into(),
                fast_ms: 150,
                mid_ms: 250,
                slow_ms: 600,
                bounce: false,
            },
            products,
            hot_switchable_skins,
        }
    }

    /// Validate that the `foreman-observatory` OS skin matches this canonical token spec without drift.
    pub fn verify_skin_alignment(&self, skin: &OsSkin) -> Result<()> {
        if skin.meta.id != self.default_skin {
            return Err(anyhow!(
                "expected skin '{}', got '{}'",
                self.default_skin,
                skin.meta.id
            ));
        }
        let check = |field: &str, actual: &str, expected: &str| -> Result<()> {
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(anyhow!(
                    "token drift in foreman-observatory.{field}: expected {expected}, got {actual}"
                ));
            }
            Ok(())
        };
        check("palette.wallpaper_top", &skin.palette.wallpaper_top, &self.dark.ground)?;
        check("palette.surface", &skin.palette.surface, &self.dark.surface)?;
        check("palette.surface_elevated", &skin.palette.surface_elevated, &self.dark.well)?;
        check("palette.accent_primary", &skin.palette.accent_primary, &self.dark.acc)?;
        check("palette.status_ok", &skin.palette.status_ok, &self.dark.live)?;
        check("typography.display_font", &skin.typography.display_font, &self.typography.display)?;
        check("typography.ui_font", &skin.typography.ui_font, &self.typography.body)?;
        check("typography.mono_font", &skin.typography.mono_font, &self.typography.mono)?;
        if skin.layout.corner_radius_px != self.shape.radius_card_px {
            return Err(anyhow!(
                "corner radius drift: expected {}px, got {}px",
                self.shape.radius_card_px,
                skin.layout.corner_radius_px
            ));
        }
        Ok(())
    }

    pub fn to_json_pretty(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    pub fn export_json(&self, path: impl AsRef<Path>) -> Result<()> {
        let p = path.as_ref();
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent)?;
        }
        let content = format!("{}\n", self.to_json_pretty()?);
        let tmp = p.with_extension("json.tmp");
        fs::write(&tmp, content)?;
        fs::rename(&tmp, p)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skin::{OsSkin, BUILTIN_FOREMAN_OBSERVATORY};

    #[test]
    fn canonical_tokens_align_with_foreman_observatory_skin() {
        let tokens = ObservatoryTokens::canonical();
        let skin = OsSkin::from_toml(BUILTIN_FOREMAN_OBSERVATORY)
            .expect("parse foreman-observatory skin");
        tokens
            .verify_skin_alignment(&skin)
            .expect("foreman-observatory skin must match canonical Dark Observatory tokens 1:1");
        assert_eq!(tokens.dark.ground, "#070807");
        assert_eq!(tokens.dark.surface, "#0d0f0d");
        assert_eq!(tokens.dark.well, "#141614");
        assert_eq!(tokens.dark.acc, "#f5a524");
        assert_eq!(tokens.dark.live, "#9bd16b");
        assert_eq!(tokens.shape.radius_card_px, 3);
        assert_eq!(tokens.hot_switchable_skins.len(), 7);
    }

    #[test]
    fn exported_tokens_json_matches_canonical_spec() {
        let tokens = ObservatoryTokens::canonical();
        let repo_json = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tokens")
            .join("ce-os-observatory.json");
        let raw = fs::read_to_string(&repo_json)
            .expect("tokens/ce-os-observatory.json must exist in wayland-shell");
        let parsed: ObservatoryTokens =
            serde_json::from_str(&raw).expect("parse tokens/ce-os-observatory.json");
        assert_eq!(parsed, tokens, "exported ce-os-observatory.json drifted from canonical Rust spec");
    }
}
