//! [neon] author: neon
//! Declarative OS Skin & Layout Engine for `ce-os-shell`.
//!
//! Every `ce-os` machine can look completely distinct — spatial dark obsidian,
//! sunlight-readable Nairobi daylight, monochrome Scandinavian rail, or tactical
//! factory telemetry — while speaking the exact same `ce-scale` + `ce-cap` +
//! `.cell` mesh protocols underneath.
//!
//! Switching a skin deterministically regenerates:
//! 1. Niri KDL compositor config (`niri/config.kdl`)
//! 2. COSMIC RON theme + compositor config (`cosmic/ce-os.ron`)
//! 3. Wayland layer-shell CSS (`ce-os-shell/layer-shell.css`)
//! 4. Live render parameters JSON (`ce-os-shell/render-params.json`)
//! with atomic file swaps and zero session restart.

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_SKIN_ID: &str = "foreman-observatory";

pub const BUILTIN_FOREMAN_OBSERVATORY: &str = include_str!("../skins/foreman-observatory.toml");
pub const BUILTIN_OBSIDIAN_GLASS: &str = include_str!("../skins/obsidian-glass.toml");
pub const BUILTIN_NAIROBI_SOLAR: &str = include_str!("../skins/nairobi-solar.toml");
pub const BUILTIN_NORDIC_MONO: &str = include_str!("../skins/nordic-mono.toml");
pub const BUILTIN_DEFAB_TACTICAL: &str = include_str!("../skins/defab-tactical.toml");
pub const BUILTIN_SHOP_HOST: &str = include_str!("../skins/shop-host.toml");
pub const BUILTIN_SCHOOL_STUDIO: &str = include_str!("../skins/school-studio.toml");

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum CompositorKind {
    Niri,
    CosmicComp,
    Cage,
    Custom,
}

impl CompositorKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Niri => "niri",
            Self::CosmicComp => "cosmic-comp",
            Self::Cage => "cage",
            Self::Custom => "custom",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ChromeStyle {
    TopIsland,
    BottomDock,
    LeftRail,
    MinimalHud,
}

impl ChromeStyle {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::TopIsland => "top-island",
            Self::BottomDock => "bottom-dock",
            Self::LeftRail => "left-rail",
            Self::MinimalHud => "minimal-hud",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SkinMeta {
    pub id: String,
    pub name: String,
    pub tagline: String,
    pub author: String,
    pub version: String,
    pub target_hardware: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompositorSpec {
    pub backend: CompositorKind,
    pub tiling_mode: String,
    pub focus_follows_mouse: bool,
    pub workspaces: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LayoutSpec {
    pub chrome_style: ChromeStyle,
    pub bar_height_px: u32,
    pub dock_enabled: bool,
    pub dock_height_px: u32,
    pub rail_width_px: u32,
    pub outer_gap_px: u32,
    pub inner_gap_px: u32,
    pub corner_radius_px: u32,
    pub border_width_px: u32,
    pub shadow_radius_px: u32,
    pub shadow_opacity: f32,
    pub blur_radius_px: u32,
    pub surface_opacity: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PaletteSpec {
    pub wallpaper_top: String,
    pub wallpaper_bottom: String,
    pub wallpaper_accent: String,
    pub wallpaper_pattern: String,
    pub surface: String,
    pub surface_elevated: String,
    pub surface_glass: String,
    pub text_primary: String,
    pub text_secondary: String,
    pub text_muted: String,
    pub accent_primary: String,
    pub accent_secondary: String,
    pub border_active: String,
    pub border_inactive: String,
    pub status_ok: String,
    pub status_warn: String,
    pub status_danger: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TypographySpec {
    pub display_font: String,
    pub ui_font: String,
    pub mono_font: String,
    pub base_size_px: u32,
    pub title_weight: u16,
    pub letter_spacing: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AnimationSpec {
    pub enabled: bool,
    pub duration_ms: u32,
    pub curve: String,
    pub spring_damping: f32,
    pub spring_stiffness: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WidgetsSpec {
    pub bar_left: Vec<String>,
    pub bar_center: Vec<String>,
    pub bar_right: Vec<String>,
    pub hud_cards: Vec<String>,
    pub launcher_style: String,
    pub show_mpesa_yield: bool,
    pub show_thermal_probes: bool,
    pub touch_target_min_px: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OsSkin {
    pub meta: SkinMeta,
    pub compositor: CompositorSpec,
    pub layout: LayoutSpec,
    pub palette: PaletteSpec,
    pub typography: TypographySpec,
    pub animation: AnimationSpec,
    pub widgets: WidgetsSpec,
}

/// RGBA color parsed from `#RRGGBB` or `#RRGGBBAA`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn parse_hex(s: &str) -> Result<Self> {
        let hex = s.trim().trim_start_matches('#');
        match hex.len() {
            6 => Ok(Self {
                r: u8::from_str_radix(&hex[0..2], 16)?,
                g: u8::from_str_radix(&hex[2..4], 16)?,
                b: u8::from_str_radix(&hex[4..6], 16)?,
                a: 255,
            }),
            8 => Ok(Self {
                r: u8::from_str_radix(&hex[0..2], 16)?,
                g: u8::from_str_radix(&hex[2..4], 16)?,
                b: u8::from_str_radix(&hex[4..6], 16)?,
                a: u8::from_str_radix(&hex[6..8], 16)?,
            }),
            _ => Err(anyhow!("invalid hex color '{s}' (expected #RRGGBB or #RRGGBBAA)")),
        }
    }

    pub fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    pub fn to_f32_tuple(self) -> (f32, f32, f32, f32) {
        (
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
            self.a as f32 / 255.0,
        )
    }

    pub fn to_css_rgba(self) -> String {
        format!(
            "rgba({}, {}, {}, {:.3})",
            self.r,
            self.g,
            self.b,
            self.a as f32 / 255.0
        )
    }

    pub fn blend_over(self, dst: Self) -> Self {
        let sa = self.a as f32 / 255.0;
        let inv = 1.0 - sa;
        Self {
            r: ((self.r as f32 * sa) + (dst.r as f32 * inv)).round().clamp(0.0, 255.0) as u8,
            g: ((self.g as f32 * sa) + (dst.g as f32 * inv)).round().clamp(0.0, 255.0) as u8,
            b: ((self.b as f32 * sa) + (dst.b as f32 * inv)).round().clamp(0.0, 255.0) as u8,
            a: 255,
        }
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let inv = 1.0 - t;
        Self {
            r: (self.r as f32 * inv + other.r as f32 * t).round() as u8,
            g: (self.g as f32 * inv + other.g as f32 * t).round() as u8,
            b: (self.b as f32 * inv + other.b as f32 * t).round() as u8,
            a: (self.a as f32 * inv + other.a as f32 * t).round() as u8,
        }
    }
}

/// All generated compositor + layer-shell configuration artifacts for a skin.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneratedConfigs {
    pub skin_id: String,
    pub niri_kdl: String,
    pub cosmic_ron: String,
    pub layer_shell_css: String,
    pub render_params_json: String,
}

/// Paths written during a live hot-switch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HotSwitchReport {
    pub skin_id: String,
    pub compositor_backend: String,
    pub active_skin_path: PathBuf,
    pub niri_kdl_path: PathBuf,
    pub cosmic_ron_path: PathBuf,
    pub layer_shell_css_path: PathBuf,
    pub render_params_path: PathBuf,
    pub live_reload_notified: bool,
}

impl OsSkin {
    pub fn from_toml(raw: &str) -> Result<Self> {
        let skin: Self = toml::from_str(raw).context("failed to parse OS skin TOML")?;
        skin.validate()?;
        Ok(skin)
    }

    pub fn load_file(path: impl AsRef<Path>) -> Result<Self> {
        let raw = fs::read_to_string(path.as_ref())
            .with_context(|| format!("failed to read skin file {}", path.as_ref().display()))?;
        Self::from_toml(&raw)
    }

    pub fn validate(&self) -> Result<()> {
        if self.meta.id.trim().is_empty() {
            return Err(anyhow!("skin meta.id cannot be empty"));
        }
        if self.compositor.workspaces.is_empty() {
            return Err(anyhow!("skin compositor.workspaces cannot be empty"));
        }
        // Validate every palette hex token eagerly.
        for (name, val) in [
            ("wallpaper_top", &self.palette.wallpaper_top),
            ("wallpaper_bottom", &self.palette.wallpaper_bottom),
            ("wallpaper_accent", &self.palette.wallpaper_accent),
            ("surface", &self.palette.surface),
            ("surface_elevated", &self.palette.surface_elevated),
            ("surface_glass", &self.palette.surface_glass),
            ("text_primary", &self.palette.text_primary),
            ("text_secondary", &self.palette.text_secondary),
            ("text_muted", &self.palette.text_muted),
            ("accent_primary", &self.palette.accent_primary),
            ("accent_secondary", &self.palette.accent_secondary),
            ("border_active", &self.palette.border_active),
            ("border_inactive", &self.palette.border_inactive),
            ("status_ok", &self.palette.status_ok),
            ("status_warn", &self.palette.status_warn),
            ("status_danger", &self.palette.status_danger),
        ] {
            Rgba::parse_hex(val)
                .with_context(|| format!("invalid color in skin '{}'.palette.{name}", self.meta.id))?;
        }
        Ok(())
    }

    /// Deterministically generate a real Niri KDL configuration file for this skin.
    pub fn render_niri_kdl(&self) -> String {
        let top_strut = match self.layout.chrome_style {
            ChromeStyle::TopIsland | ChromeStyle::MinimalHud => {
                self.layout.bar_height_px + self.layout.outer_gap_px
            }
            ChromeStyle::BottomDock => self.layout.bar_height_px,
            ChromeStyle::LeftRail => self.layout.outer_gap_px,
        };
        let bottom_strut = if self.layout.dock_enabled {
            self.layout.dock_height_px + self.layout.outer_gap_px
        } else {
            self.layout.outer_gap_px
        };
        let left_strut = match self.layout.chrome_style {
            ChromeStyle::LeftRail => self.layout.rail_width_px + self.layout.outer_gap_px,
            _ => self.layout.outer_gap_px,
        };
        let right_strut = self.layout.outer_gap_px;

        let ffm = if self.compositor.focus_follows_mouse {
            "    focus-follows-mouse max-scroll-amount=\"10%\"\n"
        } else {
            ""
        };

        let anim_block = if self.animation.enabled {
            format!(
                "animations {{\n    slowdown {:.2}\n    workspace-switch {{\n        spring damping-ratio={:.2} stiffness={:.0} epsilon=0.0001\n    }}\n    window-open {{\n        duration-ms {}\n        curve \"{}\"\n    }}\n}}\n",
                (self.animation.duration_ms as f32 / 220.0).clamp(0.4, 2.5),
                self.animation.spring_damping,
                self.animation.spring_stiffness,
                self.animation.duration_ms,
                self.animation.curve,
            )
        } else {
            "animations {\n    off\n}\n".to_string()
        };

        let mut ws_defs = String::new();
        for ws in &self.compositor.workspaces {
            ws_defs.push_str(&format!("workspace \"{ws}\"\n"));
        }

        let shadow_alpha = (self.layout.shadow_opacity * 255.0).round().clamp(0.0, 255.0) as u8;
        let shadow_color = format!("#000000{shadow_alpha:02x}");

        format!(
            r#"// Generated deterministically by ce-os-shell
// Skin: {name} ({id}) v{version}
// Tagline: {tagline}

input {{
    keyboard {{
        xkb {{
            layout "us"
        }}
    }}
    touchpad {{
        tap
        natural-scroll
    }}
{ffm}}}

layout {{
    gaps {inner_gap}
    center-focused-column "never"
    preset-column-widths {{
        proportion 0.382
        proportion 0.500
        proportion 0.618
        proportion 0.900
    }}
    default-column-width {{ proportion 0.500; }}
    focus-ring {{
        width {border_w}
        active-color "{border_active}"
        inactive-color "{border_inactive}"
    }}
    border {{
        width {border_w}
        active-color "{border_active}"
        inactive-color "{border_inactive}"
    }}
    shadow {{
        on
        softness {shadow_r}
        spread 2
        offset x=0 y=6
        color "{shadow_color}"
    }}
    struts {{
        left {left_strut}
        right {right_strut}
        top {top_strut}
        bottom {bottom_strut}
    }}
}}

{ws_defs}
{anim_block}
window-rule {{
    geometry-corner-radius {radius}
    clip-to-geometry true
    opacity {opacity:.2}
}}

spawn-at-startup "ce-os-shell" "daemon" "--skin" "{id}"

binds {{
    Mod+Space {{ spawn "ce-os-shell" "launcher" "--skin" "{id}"; }}
    Mod+Shift+S {{ spawn "ce-os-shell" "skin" "cycle"; }}
    Mod+Shift+P {{ spawn "ce-os-shell" "ceiling" "status"; }}
    Mod+Q {{ close-window; }}
    Mod+Left {{ focus-column-left; }}
    Mod+Right {{ focus-column-right; }}
    Mod+1 {{ focus-workspace 1; }}
    Mod+2 {{ focus-workspace 2; }}
    Mod+3 {{ focus-workspace 3; }}
    Mod+4 {{ focus-workspace 4; }}
}}
"#,
            name = self.meta.name,
            id = self.meta.id,
            version = self.meta.version,
            tagline = self.meta.tagline,
            ffm = ffm,
            inner_gap = self.layout.inner_gap_px,
            border_w = self.layout.border_width_px,
            border_active = self.palette.border_active,
            border_inactive = self.palette.border_inactive,
            shadow_r = self.layout.shadow_radius_px,
            shadow_color = shadow_color,
            left_strut = left_strut,
            right_strut = right_strut,
            top_strut = top_strut,
            bottom_strut = bottom_strut,
            ws_defs = ws_defs,
            anim_block = anim_block,
            radius = self.layout.corner_radius_px,
            opacity = self.layout.surface_opacity,
        )
    }

    /// Deterministically generate COSMIC RON theme & compositor layout config.
    pub fn render_cosmic_ron(&self) -> String {
        let bg = Rgba::parse_hex(&self.palette.surface)
            .unwrap_or(Rgba::new(17, 24, 39, 255))
            .to_f32_tuple();
        let elev = Rgba::parse_hex(&self.palette.surface_elevated)
            .unwrap_or(Rgba::new(26, 35, 56, 255))
            .to_f32_tuple();
        let accent = Rgba::parse_hex(&self.palette.accent_primary)
            .unwrap_or(Rgba::new(56, 189, 248, 255))
            .to_f32_tuple();
        let text = Rgba::parse_hex(&self.palette.text_primary)
            .unwrap_or(Rgba::new(248, 250, 252, 255))
            .to_f32_tuple();
        let is_dark = (bg.0 + bg.1 + bg.2) / 3.0 < 0.5;

        format!(
            r#"// Generated deterministically by ce-os-shell
// COSMIC Theme + Compositor Config for skin: {name} ({id})
(
    skin_id: "{id}",
    is_dark: {is_dark},
    autotile: {autotile},
    gaps: ({outer}, {inner}),
    active_hint: {border_w},
    corner_radii: (
        radius_0: [0.0, 0.0, 0.0, 0.0],
        radius_s: [{r_s:.1}, {r_s:.1}, {r_s:.1}, {r_s:.1}],
        radius_m: [{r_m:.1}, {r_m:.1}, {r_m:.1}, {r_m:.1}],
        radius_l: [{r_l:.1}, {r_l:.1}, {r_l:.1}, {r_l:.1}],
    ),
    palette: (
        background: ({bg0:.4}, {bg1:.4}, {bg2:.4}, {opacity:.4}),
        surface_elevated: ({el0:.4}, {el1:.4}, {el2:.4}, 1.0000),
        accent: ({ac0:.4}, {ac1:.4}, {ac2:.4}, 1.0000),
        text_primary: ({tx0:.4}, {tx1:.4}, {tx2:.4}, 1.0000),
    ),
    typography: (
        display_font: "{display_font}",
        ui_font: "{ui_font}",
        mono_font: "{mono_font}",
        base_size_px: {base_sz},
    ),
    chrome: (
        style: "{chrome}",
        bar_height_px: {bar_h},
        dock_enabled: {dock_en},
        dock_height_px: {dock_h},
        rail_width_px: {rail_w},
    ),
)
"#,
            name = self.meta.name,
            id = self.meta.id,
            is_dark = is_dark,
            autotile = self.compositor.tiling_mode == "auto-tile",
            outer = self.layout.outer_gap_px,
            inner = self.layout.inner_gap_px,
            border_w = self.layout.border_width_px,
            r_s = (self.layout.corner_radius_px as f32 * 0.5).max(2.0),
            r_m = self.layout.corner_radius_px as f32,
            r_l = (self.layout.corner_radius_px as f32 * 1.4).max(6.0),
            bg0 = bg.0,
            bg1 = bg.1,
            bg2 = bg.2,
            opacity = self.layout.surface_opacity,
            el0 = elev.0,
            el1 = elev.1,
            el2 = elev.2,
            ac0 = accent.0,
            ac1 = accent.1,
            ac2 = accent.2,
            tx0 = text.0,
            tx1 = text.1,
            tx2 = text.2,
            display_font = self.typography.display_font,
            ui_font = self.typography.ui_font,
            mono_font = self.typography.mono_font,
            base_sz = self.typography.base_size_px,
            chrome = self.layout.chrome_style.as_str(),
            bar_h = self.layout.bar_height_px,
            dock_en = self.layout.dock_enabled,
            dock_h = self.layout.dock_height_px,
            rail_w = self.layout.rail_width_px,
        )
    }

    /// Deterministically generate Wayland layer-shell CSS stylesheet for this skin.
    pub fn render_layer_shell_css(&self) -> String {
        let glass = Rgba::parse_hex(&self.palette.surface_glass)
            .unwrap_or(Rgba::new(21, 30, 50, 204))
            .to_css_rgba();
        format!(
            r#"/* Generated deterministically by ce-os-shell — skin: {id} */
/* Canonical CE-Net tokens.css aliases synced with tokens/ce-os-observatory.json */
:root {{
  --ce-skin-id: "{id}";
  --ce-chrome-style: "{chrome}";
  --ground: {ground};
  --surface: {surface};
  --well: {surface_elev};
  --panel: {glass};
  --ink: {text_primary};
  --ink-2: {text_secondary};
  --ink-3: {text_muted};
  --acc: {accent_primary};
  --acc-hi: {accent_secondary};
  --live: {status_ok};
  --ok: {status_ok};
  --warn: {status_warn};
  --bad: {status_danger};
  --disp: "{display_font}", Orbitron, system-ui, sans-serif;
  --sans: "{ui_font}", Inter, system-ui, sans-serif;
  --mono: "{mono_font}", ui-monospace, monospace;
  --r: {radius}px;
  --r-sm: 2px;
  --r-pill: 2px;
  --tick: 8px;
  --ce-surface: {surface};
  --ce-surface-elevated: {surface_elev};
  --ce-surface-glass: {glass};
  --ce-text-primary: {text_primary};
  --ce-text-secondary: {text_secondary};
  --ce-text-muted: {text_muted};
  --ce-accent-primary: {accent_primary};
  --ce-accent-secondary: {accent_secondary};
  --ce-border-active: {border_active};
  --ce-border-inactive: {border_inactive};
  --ce-status-ok: {status_ok};
  --ce-status-warn: {status_warn};
  --ce-status-danger: {status_danger};
  --ce-font-display: "{display_font}", sans-serif;
  --ce-font-ui: "{ui_font}", sans-serif;
  --ce-font-mono: "{mono_font}", monospace;
  --ce-radius: {radius}px;
  --ce-border-width: {border_w}px;
  --ce-blur: {blur}px;
  --ce-touch-min: {touch_min}px;
}}

.ce-bar, .ce-island, .ce-dock, .ce-rail, .ce-hud-card, .ce-launcher {{
  background-color: var(--ce-surface-glass);
  color: var(--ce-text-primary);
  font-family: var(--ce-font-ui);
  font-size: {base_sz}px;
  border: var(--ce-border-width) solid var(--ce-border-inactive);
  border-radius: var(--ce-radius);
}}

.ce-workspace-active, .ce-launcher-selected {{
  border-color: var(--ce-border-active);
  background-color: var(--ce-accent-primary);
}}

.ce-mono-telemetry {{
  font-family: var(--ce-font-mono);
  letter-spacing: {ls:.2}px;
}}
"#,
            id = self.meta.id,
            chrome = self.layout.chrome_style.as_str(),
            ground = self.palette.wallpaper_top,
            surface = self.palette.surface,
            surface_elev = self.palette.surface_elevated,
            glass = glass,
            text_primary = self.palette.text_primary,
            text_secondary = self.palette.text_secondary,
            text_muted = self.palette.text_muted,
            accent_primary = self.palette.accent_primary,
            accent_secondary = self.palette.accent_secondary,
            border_active = self.palette.border_active,
            border_inactive = self.palette.border_inactive,
            status_ok = self.palette.status_ok,
            status_warn = self.palette.status_warn,
            status_danger = self.palette.status_danger,
            display_font = self.typography.display_font,
            ui_font = self.typography.ui_font,
            mono_font = self.typography.mono_font,
            radius = self.layout.corner_radius_px,
            border_w = self.layout.border_width_px,
            blur = self.layout.blur_radius_px,
            touch_min = self.widgets.touch_target_min_px,
            base_sz = self.typography.base_size_px,
            ls = self.typography.letter_spacing,
        )
    }

    pub fn render_params_json(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    pub fn render_all_configs(&self) -> Result<GeneratedConfigs> {
        Ok(GeneratedConfigs {
            skin_id: self.meta.id.clone(),
            niri_kdl: self.render_niri_kdl(),
            cosmic_ron: self.render_cosmic_ron(),
            layer_shell_css: self.render_layer_shell_css(),
            render_params_json: self.render_params_json()?,
        })
    }
}

/// Manages built-in + user-supplied skins and zero-restart hot-switching.
pub struct SkinManager {
    config_root: PathBuf,
    extra_skin_dirs: Vec<PathBuf>,
}

impl SkinManager {
    pub fn new(config_root: impl Into<PathBuf>) -> Self {
        let root = config_root.into();
        let extra = vec![root.join("ce-os-shell").join("skins")];
        Self {
            config_root: root,
            extra_skin_dirs: extra,
        }
    }

    pub fn default_user() -> Self {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("/tmp/ce-os-config"));
        Self::new(base)
    }

    pub fn with_skin_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.extra_skin_dirs.push(dir.into());
        self
    }

    pub fn default_skin_id() -> &'static str {
        DEFAULT_SKIN_ID
    }

    pub fn list_skins(&self) -> Result<Vec<OsSkin>> {
        let mut by_id: BTreeMap<String, OsSkin> = BTreeMap::new();
        for raw in [
            BUILTIN_FOREMAN_OBSERVATORY,
            BUILTIN_OBSIDIAN_GLASS,
            BUILTIN_NAIROBI_SOLAR,
            BUILTIN_NORDIC_MONO,
            BUILTIN_DEFAB_TACTICAL,
            BUILTIN_SHOP_HOST,
            BUILTIN_SCHOOL_STUDIO,
        ] {
            let skin = OsSkin::from_toml(raw)?;
            by_id.insert(skin.meta.id.clone(), skin);
        }

        // User/disk skins override or extend built-ins cleanly.
        for dir in &self.extra_skin_dirs {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) == Some("toml") {
                        if let Ok(skin) = OsSkin::load_file(&path) {
                            by_id.insert(skin.meta.id.clone(), skin);
                        }
                    }
                }
            }
        }
        Ok(by_id.into_values().collect())
    }

    pub fn get_skin(&self, id: &str) -> Result<OsSkin> {
        let skins = self.list_skins()?;
        skins
            .into_iter()
            .find(|s| s.meta.id == id)
            .ok_or_else(|| anyhow!("unknown OS skin '{id}' (available: foreman-observatory, obsidian-glass, nairobi-solar, nordic-mono, defab-tactical, shop-host, school-studio)"))
    }

    pub fn active_skin_id(&self) -> Option<String> {
        let marker = self.config_root.join("ce-os-shell").join("active-skin.id");
        fs::read_to_string(marker)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    /// Atomically regenerate all compositor + layer-shell configs and trigger zero-restart reload.
    pub fn apply_skin(&self, id: &str) -> Result<HotSwitchReport> {
        let skin = self.get_skin(id)?;
        let configs = skin.render_all_configs()?;

        let shell_dir = self.config_root.join("ce-os-shell");
        let niri_dir = self.config_root.join("niri");
        let cosmic_dir = self
            .config_root
            .join("cosmic")
            .join("com.system76.CosmicTheme")
            .join("v1");

        let active_skin_path = shell_dir.join("active-skin.toml");
        let active_id_path = shell_dir.join("active-skin.id");
        let niri_kdl_path = niri_dir.join("config.kdl");
        let cosmic_ron_path = cosmic_dir.join("ce-os.ron");
        let layer_shell_css_path = shell_dir.join("layer-shell.css");
        let render_params_path = shell_dir.join("render-params.json");

        atomic_write(&active_skin_path, &toml::to_string_pretty(&skin)?)?;
        atomic_write(&active_id_path, &format!("{}\n", skin.meta.id))?;
        atomic_write(&niri_kdl_path, &configs.niri_kdl)?;
        atomic_write(&cosmic_ron_path, &configs.cosmic_ron)?;
        atomic_write(&layer_shell_css_path, &configs.layer_shell_css)?;
        atomic_write(&render_params_path, &configs.render_params_json)?;

        // Notify running compositor/shell daemon if present (Niri auto-watches config.kdl too).
        let live_reload_notified = crate::ipc::notify_live_skin_reload(&skin.meta.id);

        Ok(HotSwitchReport {
            skin_id: skin.meta.id,
            compositor_backend: skin.compositor.backend.as_str().to_string(),
            active_skin_path,
            niri_kdl_path,
            cosmic_ron_path,
            layer_shell_css_path,
            render_params_path,
            live_reload_notified,
        })
    }

    pub fn cycle_skin(&self) -> Result<HotSwitchReport> {
        let skins = self.list_skins()?;
        if skins.is_empty() {
            return Err(anyhow!("no skins available"));
        }
        let current = self.active_skin_id();
        let next_idx = current
            .and_then(|cur| skins.iter().position(|s| s.meta.id == cur))
            .map(|idx| (idx + 1) % skins.len())
            .unwrap_or(0);
        self.apply_skin(&skins[next_idx].meta.id)
    }
}

fn atomic_write(path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, content)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_four_builtin_skins_parse_and_render_deterministically() {
        let dir = std::env::temp_dir().join(format!("ce-os-skin-test-{}", std::process::id()));
        let mgr = SkinManager::new(&dir);
        let skins = mgr.list_skins().expect("list built-in skins");
        assert_eq!(skins.len(), 7);

        let ids: Vec<_> = skins.iter().map(|s| s.meta.id.as_str()).collect();
        assert!(ids.contains(&"foreman-observatory"));
        assert!(ids.contains(&"obsidian-glass"));
        assert!(ids.contains(&"nairobi-solar"));
        assert!(ids.contains(&"nordic-mono"));
        assert!(ids.contains(&"defab-tactical"));
        assert!(ids.contains(&"shop-host"));
        assert!(ids.contains(&"school-studio"));

        for skin in &skins {
            let a = skin.render_all_configs().expect("first render");
            let b = skin.render_all_configs().expect("second render");
            assert_eq!(a.niri_kdl, b.niri_kdl, "Niri KDL must be deterministic");
            assert_eq!(a.cosmic_ron, b.cosmic_ron, "COSMIC RON must be deterministic");
            assert_eq!(
                a.layer_shell_css, b.layer_shell_css,
                "layer-shell CSS must be deterministic"
            );
            assert!(a.niri_kdl.contains(&skin.meta.id));
            assert!(a.cosmic_ron.contains(&skin.meta.id));
            assert!(a.layer_shell_css.contains(&skin.palette.accent_primary));
        }

        let report = mgr
            .apply_skin("nairobi-solar")
            .expect("apply nairobi-solar");
        assert_eq!(report.skin_id, "nairobi-solar");
        assert!(report.niri_kdl_path.exists());
        assert!(report.cosmic_ron_path.exists());
        assert!(report.layer_shell_css_path.exists());
        assert!(report.render_params_path.exists());
        assert_eq!(mgr.active_skin_id().as_deref(), Some("nairobi-solar"));

        let _ = fs::remove_dir_all(&dir);
    }
}
