//! [neon] author: neon
//! Wayland `zwlr_layer_shell_v1` surface & `wl_shm` framebuffer descriptor layer.
//!
//! Computes deterministic screen-space surface layouts (`TopIsland`, `BottomDock`,
//! `LeftRail`, `MinimalHud`) and manages RGBA8888/ARGB8888 shared-memory backing
//! descriptors suitable for Wayland `wl_shm_pool`, DRM/KMS dumb buffers, or
//! headless preview rendering on both macOS and ARM64 Linux.

use crate::skin::{ChromeStyle, OsSkin};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum WaylandLayer {
    Background,
    Bottom,
    Top,
    Overlay,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct LayerAnchors {
    pub top: bool,
    pub bottom: bool,
    pub left: bool,
    pub right: bool,
}

impl LayerAnchors {
    pub const TOP_EDGE: Self = Self {
        top: true,
        bottom: false,
        left: true,
        right: true,
    };
    pub const BOTTOM_EDGE: Self = Self {
        top: false,
        bottom: true,
        left: true,
        right: true,
    };
    pub const LEFT_EDGE: Self = Self {
        top: true,
        bottom: true,
        left: true,
        right: false,
    };
    pub const FLOATING_CENTER: Self = Self {
        top: false,
        bottom: false,
        left: false,
        right: false,
    };
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn right(&self) -> u32 {
        self.x + self.width
    }

    pub const fn bottom(&self) -> u32 {
        self.y + self.height
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LayerSurfaceSpec {
    pub namespace: String,
    pub layer: WaylandLayer,
    pub anchors: LayerAnchors,
    pub exclusive_zone: i32,
    pub keyboard_interactive: bool,
    pub rect: Rect,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShellGeometry {
    pub output_width: u32,
    pub output_height: u32,
    pub chrome_style: ChromeStyle,
    pub surfaces: Vec<LayerSurfaceSpec>,
    pub workspace_area: Rect,
}

/// Compute exact Wayland layer-shell surface rectangles and remaining tiled workspace area.
pub fn compute_shell_geometry(skin: &OsSkin, width: u32, height: u32) -> ShellGeometry {
    let gap = skin.layout.outer_gap_px;
    let mut surfaces = Vec::new();
    let mut ws_x = gap;
    let ws_y;
    let ws_right = width.saturating_sub(gap);
    let mut ws_bottom = height.saturating_sub(gap);

    match skin.layout.chrome_style {
        ChromeStyle::TopIsland => {
            let island_w = (width as f32 * 0.62) as u32;
            let island_x = (width - island_w) / 2;
            let bar_h = skin.layout.bar_height_px.max(36);
            surfaces.push(LayerSurfaceSpec {
                namespace: "ce-os-top-island".to_string(),
                layer: WaylandLayer::Top,
                anchors: LayerAnchors::TOP_EDGE,
                exclusive_zone: (bar_h + gap) as i32,
                keyboard_interactive: false,
                rect: Rect::new(island_x, gap, island_w, bar_h),
            });
            ws_y = gap + bar_h + gap;

            if skin.layout.dock_enabled {
                let dock_w = (width as f32 * 0.48) as u32;
                let dock_x = (width - dock_w) / 2;
                let dock_h = skin.layout.dock_height_px.max(48);
                let dock_y = height.saturating_sub(dock_h + gap);
                surfaces.push(LayerSurfaceSpec {
                    namespace: "ce-os-glass-dock".to_string(),
                    layer: WaylandLayer::Top,
                    anchors: LayerAnchors::BOTTOM_EDGE,
                    exclusive_zone: (dock_h + gap) as i32,
                    keyboard_interactive: false,
                    rect: Rect::new(dock_x, dock_y, dock_w, dock_h),
                });
                ws_bottom = dock_y.saturating_sub(gap);
            }
        }
        ChromeStyle::BottomDock => {
            let top_h = skin.layout.bar_height_px.max(34);
            surfaces.push(LayerSurfaceSpec {
                namespace: "ce-os-sunlight-ribbon".to_string(),
                layer: WaylandLayer::Top,
                anchors: LayerAnchors::TOP_EDGE,
                exclusive_zone: top_h as i32,
                keyboard_interactive: false,
                rect: Rect::new(gap, gap / 2, width.saturating_sub(gap * 2), top_h),
            });
            ws_y = gap / 2 + top_h + gap;

            let dock_h = skin.layout.dock_height_px.max(60);
            let dock_y = height.saturating_sub(dock_h + gap / 2);
            surfaces.push(LayerSurfaceSpec {
                namespace: "ce-os-yield-dock".to_string(),
                layer: WaylandLayer::Top,
                anchors: LayerAnchors::BOTTOM_EDGE,
                exclusive_zone: (dock_h + gap) as i32,
                keyboard_interactive: false,
                rect: Rect::new(gap, dock_y, width.saturating_sub(gap * 2), dock_h),
            });
            ws_bottom = dock_y.saturating_sub(gap);
        }
        ChromeStyle::LeftRail => {
            let rail_w = skin.layout.rail_width_px.max(64);
            let top_bar_h = if skin.meta.id == "foreman-observatory" && skin.layout.bar_height_px > 0 {
                let bh = skin.layout.bar_height_px.max(36);
                surfaces.push(LayerSurfaceSpec {
                    namespace: "ce-os-observatory-topbar".to_string(),
                    layer: WaylandLayer::Top,
                    anchors: LayerAnchors::TOP_EDGE,
                    exclusive_zone: (bh + gap) as i32,
                    keyboard_interactive: false,
                    rect: Rect::new(gap, gap, width.saturating_sub(gap * 2), bh),
                });
                bh + gap
            } else {
                0
            };
            let rail_y = gap + top_bar_h;
            surfaces.push(LayerSurfaceSpec {
                namespace: if skin.meta.id == "foreman-observatory" {
                    "ce-os-observatory-rail".to_string()
                } else {
                    "ce-os-nordic-rail".to_string()
                },
                layer: WaylandLayer::Top,
                anchors: LayerAnchors::LEFT_EDGE,
                exclusive_zone: (rail_w + gap) as i32,
                keyboard_interactive: false,
                rect: Rect::new(gap, rail_y, rail_w, height.saturating_sub(rail_y + gap)),
            });
            ws_x = gap + rail_w + gap;
            ws_y = rail_y;
        }
        ChromeStyle::MinimalHud => {
            let top_h = skin.layout.bar_height_px.max(32);
            surfaces.push(LayerSurfaceSpec {
                namespace: "ce-os-tactical-hud".to_string(),
                layer: WaylandLayer::Top,
                anchors: LayerAnchors::TOP_EDGE,
                exclusive_zone: (top_h + gap) as i32,
                keyboard_interactive: false,
                rect: Rect::new(gap, gap, width.saturating_sub(gap * 2), top_h),
            });
            ws_y = gap + top_h + gap;

            let probe_h = skin.layout.dock_height_px.max(38);
            let probe_y = height.saturating_sub(probe_h + gap);
            surfaces.push(LayerSurfaceSpec {
                namespace: "ce-os-hw-probe-bar".to_string(),
                layer: WaylandLayer::Top,
                anchors: LayerAnchors::BOTTOM_EDGE,
                exclusive_zone: (probe_h + gap) as i32,
                keyboard_interactive: false,
                rect: Rect::new(gap, probe_y, width.saturating_sub(gap * 2), probe_h),
            });
            ws_bottom = probe_y.saturating_sub(gap);
        }
    }

    // Overlay launcher surface descriptor (shown on demand via Mod+Space / ce-os-shell launcher)
    let launcher_w = (width as f32 * 0.42) as u32;
    let launcher_h = (height as f32 * 0.44) as u32;
    surfaces.push(LayerSurfaceSpec {
        namespace: "ce-os-launcher-overlay".to_string(),
        layer: WaylandLayer::Overlay,
        anchors: LayerAnchors::FLOATING_CENTER,
        exclusive_zone: 0,
        keyboard_interactive: true,
        rect: Rect::new(
            (width - launcher_w) / 2,
            (height - launcher_h) / 2,
            launcher_w,
            launcher_h,
        ),
    });

    ShellGeometry {
        output_width: width,
        output_height: height,
        chrome_style: skin.layout.chrome_style,
        surfaces,
        workspace_area: Rect::new(
            ws_x,
            ws_y,
            ws_right.saturating_sub(ws_x),
            ws_bottom.saturating_sub(ws_y),
        ),
    }
}

/// Wayland `wl_shm` ARGB8888 pixel buffer descriptor with optional backing file flush.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShmBufferDescriptor {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub pixel_format: String,
    pub byte_len: usize,
    pub damage: Vec<Rect>,
}

impl ShmBufferDescriptor {
    pub fn argb8888(width: u32, height: u32) -> Self {
        let stride = width * 4;
        Self {
            width,
            height,
            stride,
            pixel_format: "WL_SHM_FORMAT_ARGB8888".to_string(),
            byte_len: (stride * height) as usize,
            damage: vec![Rect::new(0, 0, width, height)],
        }
    }

    /// Write an RGBA8888 software framebuffer into a `wl_shm`-compatible ARGB8888 (little-endian BGRA) file.
    pub fn write_argb8888_shm_file(&self, rgba: &[u8], path: impl AsRef<Path>) -> Result<PathBuf> {
        let path = path.as_ref().to_path_buf();
        let mut file: File = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)?;
        let mut bgra = Vec::with_capacity(rgba.len());
        for px in rgba.chunks_exact(4) {
            // Wayland WL_SHM_FORMAT_ARGB8888 on little-endian is B, G, R, A in memory.
            bgra.push(px[2]);
            bgra.push(px[1]);
            bgra.push(px[0]);
            bgra.push(px[3]);
        }
        file.write_all(&bgra)?;
        file.flush()?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skin::{
        OsSkin, BUILTIN_DEFAB_TACTICAL, BUILTIN_NAIROBI_SOLAR, BUILTIN_NORDIC_MONO,
        BUILTIN_OBSIDIAN_GLASS,
    };

    #[test]
    fn layer_shell_geometry_respects_chrome_styles() {
        for raw in [
            BUILTIN_OBSIDIAN_GLASS,
            BUILTIN_NAIROBI_SOLAR,
            BUILTIN_NORDIC_MONO,
            BUILTIN_DEFAB_TACTICAL,
        ] {
            let skin = OsSkin::from_toml(raw).unwrap();
            let geom = compute_shell_geometry(&skin, 1280, 720);
            assert!(geom.workspace_area.width > 900);
            assert!(geom.workspace_area.height > 450);
            assert!(geom.surfaces.iter().any(|s| s.layer == WaylandLayer::Overlay));
            if skin.layout.chrome_style == ChromeStyle::LeftRail {
                assert!(geom.workspace_area.x >= skin.layout.rail_width_px);
            }
        }
    }
}
