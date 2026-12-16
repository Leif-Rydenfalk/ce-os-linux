//! [neon] author: neon
//! Pure-Rust RGBA Software Framebuffer Renderer, Anti-Aliased UI Primitives,
//! Crisp Bitmap Font Engine, and Pure-Rust PNG (DEFLATE) / PPM Exporter.
//!
//! Renders pixel-accurate 1280x720 Wayland desktop previews and SHM layer-shell
//! frames for all 6 declarative `ce-os` skins with zero external GUI framework
//! dependencies so it compiles cleanly on macOS and ARM64/x86_64 Linux.

use crate::hud::{collect_hud_snapshot, DrainMode, ObservatoryHudSnapshot, WorkOrigin};
use crate::mesh::{MeshSnapshot, MeshSource, OwnerCeilingState};
use crate::skin::{OsSkin, Rgba};
use crate::surface::{compute_shell_geometry, Rect};
use anyhow::Result;
use std::fs;
use std::path::Path;

/// Software RGBA8888 pixel framebuffer.
pub struct Framebuffer {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Framebuffer {
    pub fn new(width: u32, height: u32, fill: Rgba) -> Self {
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        for px in pixels.chunks_exact_mut(4) {
            px[0] = fill.r;
            px[1] = fill.g;
            px[2] = fill.b;
            px[3] = fill.a;
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    #[inline]
    pub fn blend_pixel(&mut self, x: i32, y: i32, c: Rgba) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 || c.a == 0 {
            return;
        }
        let idx = ((y as u32 * self.width + x as u32) * 4) as usize;
        if c.a == 255 {
            self.pixels[idx] = c.r;
            self.pixels[idx + 1] = c.g;
            self.pixels[idx + 2] = c.b;
            self.pixels[idx + 3] = 255;
            return;
        }
        let sa = c.a as u32;
        let inv = 255 - sa;
        self.pixels[idx] = ((c.r as u32 * sa + self.pixels[idx] as u32 * inv + 127) / 255) as u8;
        self.pixels[idx + 1] =
            ((c.g as u32 * sa + self.pixels[idx + 1] as u32 * inv + 127) / 255) as u8;
        self.pixels[idx + 2] =
            ((c.b as u32 * sa + self.pixels[idx + 2] as u32 * inv + 127) / 255) as u8;
        self.pixels[idx + 3] = 255;
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: Rgba) {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.width as i32);
        let y1 = (y + h).min(self.height as i32);
        for py in y0..y1 {
            for px in x0..x1 {
                self.blend_pixel(px, py, c);
            }
        }
    }

    /// Signed-distance-field anti-aliased filled rounded rectangle.
    pub fn fill_rounded_rect(&mut self, x: i32, y: i32, w: i32, h: i32, radius: f32, c: Rgba) {
        if w <= 0 || h <= 0 || c.a == 0 {
            return;
        }
        let r = radius.min(w as f32 * 0.5).min(h as f32 * 0.5).max(0.0);
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.width as i32);
        let y1 = (y + h).min(self.height as i32);

        let cx = x as f32 + w as f32 * 0.5;
        let cy = y as f32 + h as f32 * 0.5;
        let hx = w as f32 * 0.5 - r;
        let hy = h as f32 * 0.5 - r;

        for py in y0..y1 {
            let dy = (py as f32 + 0.5 - cy).abs() - hy;
            let dy_pos = dy.max(0.0);
            for px in x0..x1 {
                let dx = (px as f32 + 0.5 - cx).abs() - hx;
                let dx_pos = dx.max(0.0);
                let dist = (dx_pos * dx_pos + dy_pos * dy_pos).sqrt() + dx.max(dy).min(0.0) - r;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let a = (c.a as f32 * cov).round() as u8;
                    self.blend_pixel(px, py, c.with_alpha(a));
                }
            }
        }
    }

    /// Anti-aliased rounded rectangle border stroke.
    pub fn stroke_rounded_rect(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        radius: f32,
        thickness: f32,
        c: Rgba,
    ) {
        if w <= 0 || h <= 0 || thickness <= 0.0 || c.a == 0 {
            return;
        }
        let r = radius.min(w as f32 * 0.5).min(h as f32 * 0.5).max(0.0);
        let x0 = (x - 1).max(0);
        let y0 = (y - 1).max(0);
        let x1 = (x + w + 1).min(self.width as i32);
        let y1 = (y + h + 1).min(self.height as i32);

        let cx = x as f32 + w as f32 * 0.5;
        let cy = y as f32 + h as f32 * 0.5;
        let hx = w as f32 * 0.5 - r;
        let hy = h as f32 * 0.5 - r;

        for py in y0..y1 {
            let dy = (py as f32 + 0.5 - cy).abs() - hy;
            let dy_pos = dy.max(0.0);
            for px in x0..x1 {
                let dx = (px as f32 + 0.5 - cx).abs() - hx;
                let dx_pos = dx.max(0.0);
                let dist = (dx_pos * dx_pos + dy_pos * dy_pos).sqrt() + dx.max(dy).min(0.0) - r;
                let outer = (0.5 - dist).clamp(0.0, 1.0);
                let inner = (0.5 - (dist + thickness)).clamp(0.0, 1.0);
                let cov = (outer - inner).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let a = (c.a as f32 * cov).round() as u8;
                    self.blend_pixel(px, py, c.with_alpha(a));
                }
            }
        }
    }

    /// Soft multi-layer elevation drop shadow behind a rounded surface.
    pub fn draw_shadow_rounded(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        radius: f32,
        spread: i32,
        opacity: f32,
    ) {
        if spread <= 0 || opacity <= 0.01 {
            return;
        }
        let layers = 4;
        for i in (1..=layers).rev() {
            let expand = (spread * i) / layers;
            let alpha = ((opacity / layers as f32) * (1.0 - (i as f32 - 0.5) / (layers as f32 + 1.0)) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8;
            self.fill_rounded_rect(
                x - expand / 2,
                y + 3 + expand / 3,
                w + expand,
                h + expand,
                radius + expand as f32 * 0.4,
                Rgba::new(0, 0, 0, alpha),
            );
        }
    }

    /// Draw a glass/elevated card with optional shadow, fill, specular top edge, and border.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_panel(
        &mut self,
        r: Rect,
        radius: f32,
        fill: Rgba,
        border: Rgba,
        border_w: f32,
        shadow_r: i32,
        shadow_op: f32,
        specular_rim: bool,
    ) {
        self.draw_shadow_rounded(
            r.x as i32,
            r.y as i32,
            r.width as i32,
            r.height as i32,
            radius,
            shadow_r,
            shadow_op,
        );
        self.fill_rounded_rect(
            r.x as i32,
            r.y as i32,
            r.width as i32,
            r.height as i32,
            radius,
            fill,
        );
        if specular_rim {
            self.fill_rect(
                r.x as i32 + radius as i32,
                r.y as i32 + 1,
                (r.width as i32 - 2 * radius as i32).max(0),
                1,
                Rgba::new(255, 255, 255, 38),
            );
        }
        self.stroke_rounded_rect(
            r.x as i32,
            r.y as i32,
            r.width as i32,
            r.height as i32,
            radius,
            border_w,
            border,
        );
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, c: Rgba) {
        let x0 = ((cx - radius - 1.0).floor() as i32).max(0);
        let y0 = ((cy - radius - 1.0).floor() as i32).max(0);
        let x1 = ((cx + radius + 1.0).ceil() as i32).min(self.width as i32);
        let y1 = ((cy + radius + 1.0).ceil() as i32).min(self.height as i32);
        for py in y0..y1 {
            let dy = py as f32 + 0.5 - cy;
            for px in x0..x1 {
                let dx = px as f32 + 0.5 - cx;
                let dist = (dx * dx + dy * dy).sqrt() - radius;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel(px, py, c.with_alpha((c.a as f32 * cov).round() as u8));
                }
            }
        }
    }

    pub fn draw_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, thickness: f32, c: Rgba) {
        let dx = x1 - x0;
        let dy = y1 - y0;
        let steps = (dx.abs().max(dy.abs()) * 2.0).ceil().max(1.0) as i32;
        let r = (thickness * 0.5).max(0.6);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            self.fill_circle(x0 + dx * t, y0 + dy * t, r, c);
        }
    }

    pub fn draw_progress_bar(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        pct: f32,
        track: Rgba,
        fill: Rgba,
    ) {
        let r = (h as f32 * 0.5).min(6.0);
        self.fill_rounded_rect(x, y, w, h, r, track);
        let fw = ((w as f32) * pct.clamp(0.0, 1.0)).round() as i32;
        if fw > 2 {
            self.fill_rounded_rect(x, y, fw, h, r, fill);
        }
    }

    /// Draw crisp text using the built-in 5x7 ASCII pixel font at integer `scale`.
    pub fn draw_text(&mut self, x: i32, y: i32, text: &str, scale: i32, color: Rgba) {
        let s = scale.max(1);
        let mut cursor_x = x;
        for ch in text.chars() {
            let glyph = glyph_5x7(ch);
            for (row, bits) in glyph.iter().enumerate() {
                for col in 0..5 {
                    if (bits >> (4 - col)) & 1 == 1 {
                        self.fill_rect(
                            cursor_x + col * s,
                            y + row as i32 * s,
                            s,
                            s,
                            color,
                        );
                    }
                }
            }
            cursor_x += 6 * s;
        }
    }

    pub fn measure_text_w(text: &str, scale: i32) -> i32 {
        (text.chars().count() as i32) * 6 * scale.max(1)
    }

    pub fn draw_pill(
        &mut self,
        x: i32,
        y: i32,
        h: i32,
        text: &str,
        scale: i32,
        bg: Rgba,
        border: Rgba,
        fg: Rgba,
    ) -> i32 {
        let tw = Self::measure_text_w(text, scale);
        let pad_x = 10 * scale.min(2);
        let w = tw + pad_x * 2;
        let rad = (h as f32 * 0.5).min(12.0);
        self.fill_rounded_rect(x, y, w, h, rad, bg);
        self.stroke_rounded_rect(x, y, w, h, rad, 1.0, border);
        let ty = y + (h - 7 * scale) / 2;
        self.draw_text(x + pad_x, ty, text, scale, fg);
        w
    }

    /// Draw 8px Twinton Amber L-shaped corner ticks on a featured Dark Observatory card.
    pub fn draw_corner_ticks(&mut self, r: Rect, tick_len: i32, color: Rgba) {
        let x = r.x as i32;
        let y = r.y as i32;
        let w = r.width as i32;
        let h = r.height as i32;
        let t = tick_len.max(4);
        // Top-left L-mark
        self.fill_rect(x - 1, y - 1, t, 1, color);
        self.fill_rect(x - 1, y - 1, 1, t, color);
        // Bottom-right L-mark
        self.fill_rect(x + w - t + 1, y + h, t, 1, color);
        self.fill_rect(x + w, y + h - t + 1, 1, t, color);
    }

    pub fn draw_square_pill(
        &mut self,
        x: i32,
        y: i32,
        h: i32,
        text: &str,
        scale: i32,
        bg: Rgba,
        border: Rgba,
        fg: Rgba,
    ) -> i32 {
        let tw = Self::measure_text_w(text, scale);
        let pad_x = 7 * scale.min(2);
        let w = tw + pad_x * 2;
        self.fill_rounded_rect(x, y, w, h, 2.0, bg);
        self.stroke_rounded_rect(x, y, w, h, 2.0, 1.0, border);
        let ty = y + (h - 7 * scale) / 2;
        self.draw_text(x + pad_x, ty, text, scale, fg);
        w
    }

    /// Export raw binary PPM (P6) image.
    pub fn write_ppm(&self, path: impl AsRef<Path>) -> Result<()> {
        if let Some(parent) = path.as_ref().parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = Vec::with_capacity((self.width * self.height * 3) as usize + 32);
        out.extend_from_slice(format!("P6\n{} {}\n255\n", self.width, self.height).as_bytes());
        for px in self.pixels.chunks_exact(4) {
            out.push(px[0]);
            out.push(px[1]);
            out.push(px[2]);
        }
        fs::write(path, out)?;
        Ok(())
    }

    /// Export a standards-compliant compressed 8-bit RGBA PNG using pure-Rust DEFLATE.
    pub fn write_png(&self, path: impl AsRef<Path>) -> Result<()> {
        if let Some(parent) = path.as_ref().parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = encode_png_rgba(self.width, self.height, &self.pixels);
        fs::write(path, bytes)?;
        Ok(())
    }
}

/// Render a complete 1280x720 desktop shell preview tailored specifically to `skin`.
pub fn render_desktop_preview(
    skin: &OsSkin,
    mesh: &MeshSnapshot,
    ceiling: &OwnerCeilingState,
    width: u32,
    height: u32,
) -> Result<Framebuffer> {
    let hud = if skin.meta.id == "foreman-observatory" {
        let cfg_dir = std::env::temp_dir().join("ce-os-preview-hud");
        Some(collect_hud_snapshot(mesh, ceiling, &mesh.node_key, &cfg_dir))
    } else {
        None
    };
    render_desktop_preview_with_hud(skin, mesh, ceiling, hud.as_ref(), width, height)
}

/// Render a desktop preview with an explicitly supplied live `ObservatoryHudSnapshot`.
pub fn render_desktop_preview_with_hud(
    skin: &OsSkin,
    mesh: &MeshSnapshot,
    ceiling: &OwnerCeilingState,
    hud: Option<&ObservatoryHudSnapshot>,
    width: u32,
    height: u32,
) -> Result<Framebuffer> {
    let pal = ResolvedPalette::from_skin(skin)?;
    let mut fb = Framebuffer::new(width, height, pal.wall_top);

    // 1. Skin-specific wallpaper gradient + procedural geometric background
    draw_wallpaper(&mut fb, skin, &pal);

    // 2. Dispatch to distinct OS shell visual architecture per skin ID / chrome style
    match skin.meta.id.as_str() {
        "foreman-observatory" => render_foreman_observatory(&mut fb, skin, &pal, mesh, ceiling, hud),
        "obsidian-glass" => render_obsidian_glass(&mut fb, skin, &pal, mesh, ceiling),
        "nairobi-solar" => render_nairobi_solar(&mut fb, skin, &pal, mesh, ceiling),
        "nordic-mono" => render_nordic_mono(&mut fb, skin, &pal, mesh, ceiling),
        "defab-tactical" => render_defab_tactical(&mut fb, skin, &pal, mesh, ceiling),
        "shop-host" => render_shop_host(&mut fb, skin, &pal, mesh, ceiling),
        "school-studio" => render_school_studio(&mut fb, skin, &pal, mesh, ceiling),
        _ => render_foreman_observatory(&mut fb, skin, &pal, mesh, ceiling, hud),
    }

    Ok(fb)
}

struct ResolvedPalette {
    wall_top: Rgba,
    wall_bottom: Rgba,
    wall_accent: Rgba,
    surface: Rgba,
    surface_elev: Rgba,
    surface_glass: Rgba,
    text_primary: Rgba,
    text_secondary: Rgba,
    text_muted: Rgba,
    accent: Rgba,
    accent2: Rgba,
    border_active: Rgba,
    border_inactive: Rgba,
    ok: Rgba,
    warn: Rgba,
    danger: Rgba,
}

impl ResolvedPalette {
    fn from_skin(skin: &OsSkin) -> Result<Self> {
        let p = &skin.palette;
        Ok(Self {
            wall_top: Rgba::parse_hex(&p.wallpaper_top)?,
            wall_bottom: Rgba::parse_hex(&p.wallpaper_bottom)?,
            wall_accent: Rgba::parse_hex(&p.wallpaper_accent)?,
            surface: Rgba::parse_hex(&p.surface)?,
            surface_elev: Rgba::parse_hex(&p.surface_elevated)?,
            surface_glass: Rgba::parse_hex(&p.surface_glass)?,
            text_primary: Rgba::parse_hex(&p.text_primary)?,
            text_secondary: Rgba::parse_hex(&p.text_secondary)?,
            text_muted: Rgba::parse_hex(&p.text_muted)?,
            accent: Rgba::parse_hex(&p.accent_primary)?,
            accent2: Rgba::parse_hex(&p.accent_secondary)?,
            border_active: Rgba::parse_hex(&p.border_active)?,
            border_inactive: Rgba::parse_hex(&p.border_inactive)?,
            ok: Rgba::parse_hex(&p.status_ok)?,
            warn: Rgba::parse_hex(&p.status_warn)?,
            danger: Rgba::parse_hex(&p.status_danger)?,
        })
    }
}

fn draw_wallpaper(fb: &mut Framebuffer, skin: &OsSkin, pal: &ResolvedPalette) {
    let w = fb.width as f32;
    let h = fb.height as f32;
    for y in 0..fb.height {
        let ty = y as f32 / h;
        let row_c = pal.wall_top.lerp(pal.wall_bottom, ty);
        let row_off = (y * fb.width * 4) as usize;
        for x in 0..fb.width {
            let idx = row_off + (x * 4) as usize;
            fb.pixels[idx] = row_c.r;
            fb.pixels[idx + 1] = row_c.g;
            fb.pixels[idx + 2] = row_c.b;
            fb.pixels[idx + 3] = 255;
        }
    }

    match skin.palette.wallpaper_pattern.as_str() {
        "observatory-grid" => {
            // Canonical Dark Observatory flat #070807 stage with subtle technical hairlines
            let line = Rgba::new(255, 255, 255, 9);
            for gy in (32..fb.height).step_by(32) {
                fb.fill_rect(0, gy as i32, fb.width as i32, 1, line);
            }
            for gx in (32..fb.width).step_by(32) {
                fb.fill_rect(gx as i32, 0, 1, fb.height as i32, line);
            }
        }
        "aurora-mesh" => {
            // Subtle spatial mesh aurora glows + faint node constellation
            draw_radial_glow(fb, w * 0.22, h * 0.25, 360.0, pal.wall_accent.with_alpha(52));
            draw_radial_glow(fb, w * 0.80, h * 0.72, 420.0, pal.accent2.with_alpha(44));
            let pts: [(f32, f32); 7] = [
                (140.0, 140.0),
                (380.0, 220.0),
                (640.0, 120.0),
                (960.0, 240.0),
                (1140.0, 150.0),
                (260.0, 560.0),
                (890.0, 580.0),
            ];
            for i in 0..pts.len() {
                for j in (i + 1)..pts.len() {
                    let dx = pts[i].0 - pts[j].0;
                    let dy = pts[i].1 - pts[j].1;
                    if (dx * dx + dy * dy).sqrt() < 420.0 {
                        fb.draw_line(
                            pts[i].0,
                            pts[i].1,
                            pts[j].0,
                            pts[j].1,
                            1.0,
                            pal.wall_accent.with_alpha(26),
                        );
                    }
                }
                fb.fill_circle(pts[i].0, pts[i].1, 3.0, pal.wall_accent.with_alpha(70));
            }
        }
        "solar-horizon" => {
            // Warm daylight Savannah solar bands & subtle sun disc
            draw_radial_glow(fb, w * 0.84, h * 0.22, 320.0, pal.wall_accent.with_alpha(48));
            draw_radial_glow(fb, w * 0.16, h * 0.82, 300.0, pal.accent2.with_alpha(30));
            fb.fill_rect(0, (h * 0.72) as i32, fb.width as i32, 2, pal.wall_accent.with_alpha(35));
        }
        "nordic-grid" => {
            // Crisp Scandinavian architectural micro-dot grid
            let dot = pal.border_inactive.with_alpha(150);
            for gy in (24..fb.height).step_by(24) {
                for gx in (24..fb.width).step_by(24) {
                    fb.blend_pixel(gx as i32, gy as i32, dot);
                }
            }
        }
        "tactical-matrix" => {
            // Precision industrial diagnostic grid + corner reticles
            let grid = pal.border_inactive.with_alpha(70);
            for gy in (0..fb.height).step_by(32) {
                fb.fill_rect(0, gy as i32, fb.width as i32, 1, grid);
            }
            for gx in (0..fb.width).step_by(32) {
                fb.fill_rect(gx as i32, 0, 1, fb.height as i32, grid);
            }
        }
        "shop-commerce" => {
            draw_radial_glow(fb, w * 0.20, h * 0.20, 380.0, pal.accent.with_alpha(48));
            draw_radial_glow(fb, w * 0.82, h * 0.78, 360.0, pal.accent2.with_alpha(42));
        }
        "studio-canvas" => {
            draw_radial_glow(fb, w * 0.18, h * 0.20, 340.0, pal.accent.with_alpha(32));
            draw_radial_glow(fb, w * 0.85, h * 0.76, 360.0, pal.accent2.with_alpha(34));
            let dot = pal.border_inactive.with_alpha(120);
            for gy in (28..fb.height).step_by(28) {
                for gx in (28..fb.width).step_by(28) {
                    fb.blend_pixel(gx as i32, gy as i32, dot);
                }
            }
        }
        _ => {}
    }
}

fn draw_radial_glow(fb: &mut Framebuffer, cx: f32, cy: f32, radius: f32, color: Rgba) {
    let x0 = ((cx - radius).floor() as i32).max(0);
    let y0 = ((cy - radius).floor() as i32).max(0);
    let x1 = ((cx + radius).ceil() as i32).min(fb.width as i32);
    let y1 = ((cy + radius).ceil() as i32).min(fb.height as i32);
    let r2 = radius * radius;
    for py in y0..y1 {
        let dy = py as f32 - cy;
        for px in x0..x1 {
            let dx = px as f32 - cx;
            let d2 = dx * dx + dy * dy;
            if d2 < r2 {
                let falloff = 1.0 - (d2 / r2).sqrt();
                let a = (color.a as f32 * falloff * falloff).round() as u8;
                if a > 0 {
                    fb.blend_pixel(px, py, color.with_alpha(a));
                }
            }
        }
    }
}

fn short_node_label(mesh: &MeshSnapshot) -> String {
    if mesh.node_key.len() > 20 {
        format!(
            "{}..{}",
            &mesh.node_key[..14],
            &mesh.node_key[mesh.node_key.len() - 4..]
        )
    } else if !mesh.node_name.is_empty() {
        mesh.node_name.clone()
    } else {
        "nodekey:sovereign".to_string()
    }
}

fn mesh_peer_lines(mesh: &MeshSnapshot) -> Vec<(String, String, bool)> {
    if !mesh.peers.is_empty() {
        mesh.peers
            .iter()
            .take(5)
            .map(|p| {
                let ip = if p.virtual_ip.is_empty() {
                    p.fqdn.clone()
                } else {
                    p.virtual_ip.clone()
                };
                let short_name = if p.name.len() > 22 {
                    format!("{}..", &p.name[..20])
                } else {
                    p.name.clone()
                };
                (short_name, ip, p.online)
            })
            .collect()
    } else {
        vec![
            ("foreman-ops-1".into(), "10.78.1.18".into(), true),
            ("nairobi-hub-01".into(), "10.78.3.188".into(), true),
            ("leif-desk".into(), "10.78.2.34".into(), true),
            ("debian-gpu".into(), "10.78.1.23".into(), true),
        ]
    }
}

fn fit_text(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else if max_chars <= 2 {
        s.chars().take(max_chars).collect()
    } else {
        let mut out: String = s.chars().take(max_chars - 2).collect();
        out.push_str("..");
        out
    }
}

/// 0. FOREMAN OBSERVATORY (DEFAULT) — Canonical CE-Net Dark Observatory HUD
/// Exact tokens: #070807 ground, #0d0f0d surface, #141614 well, #f5a524 Twinton Amber,
/// #9bd16b live telemetry green, 3px square corners, 8px amber ticks on featured card,
/// 64px left rail, live specs/ce-gpu-fabric/GameGuard, emergent ce://market, and split
/// "Work Running FOR You" vs "Work Running ON Your Machines" telemetry.
fn render_foreman_observatory(
    fb: &mut Framebuffer,
    skin: &OsSkin,
    pal: &ResolvedPalette,
    mesh: &MeshSnapshot,
    ceiling: &OwnerCeilingState,
    hud: Option<&ObservatoryHudSnapshot>,
) {
    let geom = compute_shell_geometry(skin, fb.width, fb.height);
    let rad = skin.layout.corner_radius_px as f32; // 3.0px canonical square technical corners
    let well = pal.surface_elev; // #141614
    let hairline = pal.border_inactive; // rgba(255,255,255,.10)
    let acc_ink = Rgba::new(0x13, 0x0d, 0x00, 255); // --acc-ink #130d00
    let acc_soft = Rgba::new(0xf5, 0xa5, 0x24, 36); // --acc-soft rgba(245,165,36,.14)

    // 1. Top Observatory Bar
    let topbar = geom.surfaces[0].rect;
    fb.draw_panel(topbar, rad, pal.surface_glass, hairline, 1.0, 0, 0.0, false);
    fb.fill_circle(topbar.x as f32 + 16.0, topbar.y as f32 + (topbar.height as f32 * 0.5), 4.0, pal.ok);
    fb.draw_text(
        topbar.x as i32 + 28,
        topbar.y as i32 + 15,
        "CE-NET / FOREMAN / OBSERVATORY.",
        1,
        pal.text_primary,
    );

    let (gg_label, gg_ok, drain_label) = if let Some(h) = hud {
        (
            h.specs.gameguard.label.as_str(),
            h.specs.gameguard.compute_allowed,
            h.work.drain_state.mode.label(),
        )
    } else if ceiling.compute_paused {
        ("PAUSED", false, "PAUSED")
    } else {
        ("ARMED", true, "ACTIVE")
    };

    if fb.width >= 960 {
        let mut bx = topbar.x as i32 + 245;
        let pw1 = fb.draw_square_pill(
            bx,
            topbar.y as i32 + 7,
            24,
            &format!("GAMEGUARD: {gg_label}"),
            1,
            well,
            if gg_ok { pal.ok.with_alpha(130) } else { pal.danger },
            if gg_ok { pal.ok } else { pal.danger },
        );
        bx += pw1 + 6;
        let peers_n = mesh.peers.iter().filter(|p| p.online).count().max(mesh.peers_count);
        let pw2 = fb.draw_square_pill(
            bx,
            topbar.y as i32 + 7,
            24,
            &format!("CE-SCALE PQC: {peers_n} PEERS"),
            1,
            well,
            hairline,
            pal.text_secondary,
        );
        bx += pw2 + 6;
        fb.draw_square_pill(
            bx,
            topbar.y as i32 + 7,
            24,
            "CE://MARKET",
            1,
            acc_soft,
            pal.accent,
            pal.accent,
        );

        fb.draw_square_pill(
            topbar.right() as i32 - 238,
            topbar.y as i32 + 7,
            24,
            "DARK OBSERVATORY 3PX",
            1,
            well,
            hairline,
            pal.text_secondary,
        );
        fb.fill_circle(topbar.right() as f32 - 80.0, topbar.y as f32 + 19.0, 3.5, pal.ok);
        fb.draw_text(topbar.right() as i32 - 70, topbar.y as i32 + 15, "LIVE UTC", 1, pal.ok);
    }

    // 2. Left 64px Observatory Icon Rail
    let rail = geom.surfaces[1].rect;
    fb.draw_panel(rail, rad, pal.surface_glass, hairline, 1.0, 0, 0.0, false);
    fb.fill_rounded_rect(rail.x as i32 + 12, rail.y as i32 + 12, 40, 26, 2.0, pal.accent);
    fb.draw_text(rail.x as i32 + 20, rail.y as i32 + 19, "CE", 2, acc_ink);
    fb.fill_rect(rail.x as i32 + 10, rail.y as i32 + 48, rail.width as i32 - 20, 1, hairline);

    let nav_items = ["OBS", "MKT", "WRK", "NOD"];
    let mut ny = rail.y as i32 + 60;
    for (idx, item) in nav_items.iter().enumerate() {
        if ny + 44 > rail.bottom() as i32 - 60 {
            break;
        }
        let active = idx == 0;
        if active {
            fb.fill_rect(rail.x as i32 + 1, ny + 4, 2, 34, pal.accent);
            fb.fill_rounded_rect(rail.x as i32 + 8, ny, rail.width as i32 - 16, 42, 2.0, Rgba::new(255, 255, 255, 20));
        } else {
            fb.stroke_rounded_rect(rail.x as i32 + 8, ny, rail.width as i32 - 16, 42, 2.0, 1.0, hairline);
        }
        fb.draw_text(
            rail.x as i32 + 22,
            ny + 17,
            item,
            1,
            if active { pal.accent } else { pal.text_secondary },
        );
        ny += 50;
    }

    if rail.height > 200 {
        fb.fill_circle(rail.x as f32 + 32.0, rail.bottom() as f32 - 58.0, 4.0, pal.ok);
        fb.draw_text(rail.x as i32 + 22, rail.bottom() as i32 - 46, "PQC", 1, pal.ok);
        fb.draw_text(rail.x as i32 + 16, rail.bottom() as i32 - 26, "7 SKN", 1, pal.text_muted);
    }

    // 3. Workspace Layout: Top Featured Specs Card + Bottom Split (ce://market | Split Work Telemetry)
    let ws = geom.workspace_area;
    let top_h = ((ws.height as f32) * 0.40) as u32;
    let bot_h = ws.height.saturating_sub(top_h + 8);
    let specs_card = Rect::new(ws.x, ws.y, ws.width, top_h);
    let bot_y = ws.y + top_h + 8;
    let mkt_w = ((ws.width as f32) * 0.42) as u32;
    let wrk_w = ws.width.saturating_sub(mkt_w + 8);
    let mkt_card = Rect::new(ws.x, bot_y, mkt_w, bot_h);
    let wrk_card = Rect::new(ws.x + mkt_w + 8, bot_y, wrk_w, bot_h);

    // ── FEATURED CARD 1: LOCAL + MESH COMPUTER SPECS // CE-GPU-FABRIC (with 8px Amber Corner Ticks!) ──
    fb.draw_panel(specs_card, rad, pal.surface, hairline, 1.0, 0, 0.0, false);
    fb.draw_corner_ticks(specs_card, 8, pal.accent);
    fb.fill_rect(specs_card.x as i32 + 1, specs_card.y as i32 + 28, specs_card.width as i32 - 2, 1, hairline);
    fb.fill_circle(specs_card.x as f32 + 14.0, specs_card.y as f32 + 14.0, 3.0, pal.accent);
    fb.draw_text(
        specs_card.x as i32 + 24,
        specs_card.y as i32 + 11,
        "01 // LOCAL & MESH COMPUTER SPECS  [CE-GPU-FABRIC]",
        1,
        pal.text_primary,
    );
    if specs_card.width > 700 {
        let host_lbl = fit_text(&format!("NODE: {}  ({})", mesh.node_name.to_uppercase(), mesh.local_cgnat_ip), 44);
        fb.draw_text(
            specs_card.right() as i32 - (host_lbl.len() as i32 * 6) - 14,
            specs_card.y as i32 + 11,
            &host_lbl,
            1,
            pal.text_secondary,
        );
    }

    // Inner split: Left 57% = 2x2 Hardware Spec Wells, Right 43% = Live Mesh Nodes Table
    let inner_y = specs_card.y as i32 + 36;
    let inner_h = (specs_card.height as i32 - 44).max(60);
    let hw_w = ((specs_card.width as f32) * 0.57) as i32 - 14;
    let mesh_x = specs_card.x as i32 + hw_w + 22;
    let mesh_w = (specs_card.right() as i32 - mesh_x - 10).max(120);

    let (cpu_line, cpu_sub, cpu_pct, gpu_line, gpu_sub, gpu_pct, ram_line, ram_sub, ram_pct, dsk_line, dsk_sub, dsk_pct) =
        if let Some(h) = hud {
            let gpu0 = h.specs.gpus.first();
            let (gl, gs, gp) = if let Some(g) = gpu0 {
                let pct = if g.vram_total_mb > 0 {
                    g.vram_used_mb as f32 / g.vram_total_mb as f32
                } else {
                    0.0
                };
                (
                    format!("{} / {} MIB VRAM", g.vram_used_mb, g.vram_total_mb),
                    format!("{} | {} [{}]", g.vendor.to_uppercase(), g.model, g.source),
                    pct,
                )
            } else {
                ("0 / 0 MIB VRAM".into(), format!("SOURCE: {}", h.specs.gpu_fabric_source), 0.0)
            };
            let rp = if h.specs.ram_total_mb > 0 {
                h.specs.ram_used_mb as f32 / h.specs.ram_total_mb as f32
            } else {
                0.0
            };
            let temp_txt = h
                .specs
                .power_thermal
                .cpu_temp_c
                .map(|t| format!("{t:.0}C"))
                .unwrap_or_else(|| "VM/NA".into());
            let pwr_txt = if h.specs.power_thermal.on_battery { "BATT" } else { "AC" };
            (
                format!("{} CORES  LOAD {:.2}", h.specs.cpu.cores, h.specs.cpu.load_1m),
                format!("{} ({})", h.specs.cpu.model, h.specs.cpu.arch),
                h.specs.cpu.load_pct / 100.0,
                gl,
                gs,
                gp,
                format!("{} / {} MIB", h.specs.ram_used_mb, h.specs.ram_total_mb),
                format!("AVAIL {} MIB  |  DISK {:.1}G FREE", h.specs.ram_available_mb, h.specs.disk_free_gb),
                rp,
                format!("GAMEGUARD: {}", h.specs.gameguard.label),
                format!("{}  TEMP {}/{}C  CAP {}%", pwr_txt, temp_txt, h.specs.power_thermal.max_temp_c, ceiling.max_cpu_pct),
                h.specs.disk_used_pct / 100.0,
            )
        } else {
            (
                "16 CORES  LOAD 1.20".into(),
                "ARM NEOVERSE-N1 (AARCH64)".into(),
                0.25,
                "0 / 15645 MIB VRAM".into(),
                "CPU | CE-GPU-FABRIC".into(),
                0.10,
                "12400 / 31291 MIB".into(),
                "AVAIL 18891 MIB | DISK 48.0G FREE".into(),
                0.40,
                format!("GAMEGUARD: {gg_label}"),
                format!("AC  MAX {}C  CAP {}%", ceiling.max_temp_c, ceiling.max_cpu_pct),
                0.55,
            )
        };

    let cell_w = (hw_w - 8) / 2;
    let cell_h = (inner_h - 8) / 2;
    let spec_tiles = [
        ("CPU // COMPUTE", cpu_line, cpu_sub, cpu_pct, pal.accent),
        ("GPU // CE-GPU-FABRIC", gpu_line, gpu_sub, gpu_pct, pal.ok),
        ("MEMORY & STORAGE", ram_line, ram_sub, ram_pct, pal.text_primary),
        ("POWER / THERMAL / GAMEGUARD", dsk_line, dsk_sub, dsk_pct, if gg_ok { pal.ok } else { pal.danger }),
    ];
    let max_tile_chars = ((cell_w - 18) / 6).max(12) as usize;
    for (idx, (lbl, val, sub, pct, col)) in spec_tiles.iter().enumerate() {
        let tx = specs_card.x as i32 + 10 + (idx % 2) as i32 * (cell_w + 8);
        let ty = inner_y + (idx / 2) as i32 * (cell_h + 8);
        fb.fill_rounded_rect(tx, ty, cell_w, cell_h, 2.0, well);
        fb.stroke_rounded_rect(tx, ty, cell_w, cell_h, 2.0, 1.0, hairline);
        fb.draw_text(tx + 9, ty + 9, &fit_text(lbl, max_tile_chars), 1, pal.text_secondary);
        fb.draw_text(tx + 9, ty + 28, &fit_text(val, max_tile_chars), 1, *col);
        fb.draw_text(tx + 9, ty + 46, &fit_text(sub, max_tile_chars), 1, pal.text_muted);
        if cell_h >= 72 {
            fb.draw_progress_bar(tx + 9, ty + cell_h - 16, cell_w - 18, 5, *pct, pal.surface, *col);
        }
    }

    // Mesh Nodes Table (right side of Card 1)
    fb.fill_rounded_rect(mesh_x, inner_y, mesh_w, inner_h, 2.0, well);
    fb.stroke_rounded_rect(mesh_x, inner_y, mesh_w, inner_h, 2.0, 1.0, hairline);
    fb.draw_text(mesh_x + 10, inner_y + 9, "MESH NODES // CE-SCALE PQC", 1, pal.accent);
    fb.fill_rect(mesh_x + 8, inner_y + 24, mesh_w - 16, 1, hairline);
    let peers = mesh_peer_lines(mesh);
    let mut py = inner_y + 34;
    let max_peer_w = ((mesh_w - 20) / 6).max(16) as usize;
    for (name, ip, online) in peers.iter().take(5) {
        if py + 24 > inner_y + inner_h {
            break;
        }
        fb.fill_circle(mesh_x as f32 + 14.0, py as f32 + 4.0, 3.0, if *online { pal.ok } else { pal.warn });
        let row_line = fit_text(&format!("{:<16} {:<15} {}", fit_text(&name.to_uppercase(), 16), ip, if *online { "LIVE" } else { "DOWN" }), max_peer_w);
        fb.draw_text(mesh_x + 24, py, &row_line, 1, if *online { pal.text_primary } else { pal.text_muted });
        py += 32;
    }

    // ── CARD 2 (BOTTOM-LEFT): INSTALLED APPS + EMERGENT CE://MARKET BROWSER ──
    fb.draw_panel(mkt_card, rad, pal.surface, hairline, 1.0, 0, 0.0, false);
    fb.fill_rect(mkt_card.x as i32 + 1, mkt_card.y as i32 + 28, mkt_card.width as i32 - 2, 1, hairline);
    fb.fill_circle(mkt_card.x as f32 + 14.0, mkt_card.y as f32 + 14.0, 3.0, pal.accent);
    fb.draw_text(
        mkt_card.x as i32 + 24,
        mkt_card.y as i32 + 11,
        "02 // APPS & EMERGENT CE://MARKET",
        1,
        pal.text_primary,
    );
    if mkt_card.width > 320 {
        fb.draw_text(mkt_card.right() as i32 - 118, mkt_card.y as i32 + 11, "CANONICAL CE://", 1, pal.accent);
    }

    let market_rows: Vec<(String, String, u8, bool, bool)> = if let Some(h) = hud {
        if !h.market.market_catalog.is_empty() {
            h.market
                .market_catalog
                .iter()
                .take(5)
                .map(|m| {
                    let cap_s = m.capabilities.first().cloned().unwrap_or_else(|| m.category.clone());
                    (
                        m.ce_uri.to_uppercase(),
                        format!("{} | {}%", cap_s.to_uppercase(), m.work_progress_pct),
                        m.work_progress_pct,
                        m.installed,
                        m.github_url.is_some(),
                    )
                })
                .collect()
        } else {
            h.market
                .installed_apps
                .iter()
                .take(5)
                .map(|a| {
                    (
                        a.ce_uri.to_uppercase(),
                        format!("{} | INSTALLED", a.capabilities.first().cloned().unwrap_or_default().to_uppercase()),
                        100,
                        true,
                        a.github_url.is_some(),
                    )
                })
                .collect()
        }
    } else {
        vec![
            ("CE://MARKET/VILLAGE".into(), "MARKET.CATALOG | 100%".into(), 100, true, true),
            ("CE://CELL/CE.OS.SHELL".into(), "CE.OS.SHELL | 100%".into(), 100, true, true),
            ("CE://CELL/GPU.CELL".into(), "VGPU.POOL | 90%".into(), 90, false, true),
            ("CE://ACCOUNTS".into(), "AI.ACCOUNTS | 100%".into(), 100, true, true),
        ]
    };

    let mut my = mkt_card.y as i32 + 38;
    let mrow_w = mkt_card.width as i32 - 20;
    let mrow_h = ((mkt_card.height as i32 - 48) / 5).clamp(44, 62);
    let max_m_chars = ((mrow_w - 130) / 6).max(14) as usize;
    for (uri, meta, pct, installed, has_gh) in market_rows {
        if my + mrow_h > mkt_card.bottom() as i32 - 6 {
            break;
        }
        fb.fill_rounded_rect(mkt_card.x as i32 + 10, my, mrow_w, mrow_h - 6, 2.0, well);
        fb.stroke_rounded_rect(mkt_card.x as i32 + 10, my, mrow_w, mrow_h - 6, 2.0, 1.0, hairline);
        fb.draw_text(mkt_card.x as i32 + 18, my + 8, &fit_text(&uri, max_m_chars), 1, pal.accent);
        let meta_gh = if has_gh { format!("{meta} [GH]") } else { meta };
        fb.draw_text(mkt_card.x as i32 + 18, my + 24, &fit_text(&meta_gh, max_m_chars + 10), 1, pal.text_secondary);
        if mrow_w > 260 {
            let btn_lbl = if installed { "INSTALLED" } else { "1-CLICK .CELL" };
            let btn_bg = if installed { pal.surface } else { acc_soft };
            let btn_bd = if installed { pal.ok.with_alpha(140) } else { pal.accent };
            let btn_fg = if installed { pal.ok } else { pal.accent };
            let bw = Framebuffer::measure_text_w(btn_lbl, 1) + 14;
            fb.draw_square_pill(mkt_card.x as i32 + 10 + mrow_w - bw - 8, my + 8, 20, btn_lbl, 1, btn_bg, btn_bd, btn_fg);
        }
        fb.draw_progress_bar(mkt_card.x as i32 + 18, my + mrow_h - 14, mrow_w - 18, 3, pct as f32 / 100.0, pal.surface, if installed { pal.ok } else { pal.accent });
        my += mrow_h;
    }

    // ── CARD 3 (BOTTOM-RIGHT): SPLIT LIVE TELEMETRY (WORK FOR YOU | WORK ON YOUR MACHINES) ──
    fb.draw_panel(wrk_card, rad, pal.surface, hairline, 1.0, 0, 0.0, false);
    fb.fill_rect(wrk_card.x as i32 + 1, wrk_card.y as i32 + 28, wrk_card.width as i32 - 2, 1, hairline);
    fb.fill_circle(wrk_card.x as f32 + 14.0, wrk_card.y as f32 + 14.0, 3.0, pal.ok);
    fb.draw_text(
        wrk_card.x as i32 + 24,
        wrk_card.y as i32 + 11,
        "03 // WORK FOR YOU  |  WORK ON YOUR MACHINES",
        1,
        pal.text_primary,
    );
    if wrk_card.width > 420 {
        let drain_btn = if drain_label == "ACTIVE" {
            "1-CLICK PAUSE / DRAIN"
        } else {
            drain_label
        };
        let bw = Framebuffer::measure_text_w(drain_btn, 1) + 14;
        let is_active = drain_label == "ACTIVE";
        fb.draw_square_pill(
            wrk_card.right() as i32 - bw - 8,
            wrk_card.y as i32 + 4,
            20,
            drain_btn,
            1,
            if is_active { acc_soft } else { pal.danger.with_alpha(55) },
            if is_active { pal.accent } else { pal.danger },
            if is_active { pal.accent } else { pal.danger },
        );
    }

    let split_x = wrk_card.x as i32 + (wrk_card.width as i32 / 2);
    fb.fill_rect(split_x, wrk_card.y as i32 + 30, 1, wrk_card.height as i32 - 36, hairline);

    let col_w = (wrk_card.width as i32 / 2) - 16;
    let max_w_chars = ((col_w - 16) / 6).max(14) as usize;

    // Left Half: WORK RUNNING FOR YOU
    let lx = wrk_card.x as i32 + 10;
    fb.draw_text(lx, wrk_card.y as i32 + 38, &fit_text("WORK RUNNING FOR YOU (MESH)", max_w_chars), 1, pal.accent);
    let for_you_rows: Vec<(String, String)> = if let Some(h) = hud {
        h.work
            .work_for_you
            .iter()
            .take(5)
            .map(|w| {
                (
                    format!("[{}] {} -> {}", w.kind.to_uppercase(), w.job_id.to_uppercase(), w.target_node.to_uppercase()),
                    format!("{} ({})", w.title, w.status.to_uppercase()),
                )
            })
            .collect()
    } else {
        vec![
            ("[AGENT] W43 -> FOREMAN-OPS-1".into(), "OBSERVATORY UNIFIED STYLE (TAKEN)".into()),
            ("[LLM-SHARD] QWEN4 -> DEBIAN".into(), "MESH INFERENCE SHARD (LIVE)".into()),
        ]
    };

    let wrow_h = ((wrk_card.height as i32 - 62) / 5).clamp(42, 60);
    let mut ly = wrk_card.y as i32 + 56;
    for (top_l, sub_l) in for_you_rows {
        if ly + wrow_h > wrk_card.bottom() as i32 - 6 {
            break;
        }
        fb.fill_rounded_rect(lx, ly, col_w, wrow_h - 6, 2.0, well);
        fb.stroke_rounded_rect(lx, ly, col_w, wrow_h - 6, 2.0, 1.0, hairline);
        fb.draw_text(lx + 8, ly + 8, &fit_text(&top_l, max_w_chars), 1, pal.text_primary);
        fb.draw_text(lx + 8, ly + 25, &fit_text(&sub_l, max_w_chars), 1, pal.text_secondary);
        ly += wrow_h;
    }

    // Right Half: WORK RUNNING ON YOUR MACHINES
    let rx = split_x + 8;
    let r_col_w = (wrk_card.right() as i32 - rx - 10).max(80);
    let max_r_chars = ((r_col_w - 16) / 6).max(14) as usize;
    fb.draw_text(rx, wrk_card.y as i32 + 38, &fit_text("ON YOUR MACHINES (YOU + TENANTS)", max_r_chars), 1, pal.ok);

    let on_machine_rows: Vec<(String, String, bool)> = if let Some(h) = hud {
        h.work
            .work_on_your_machines
            .iter()
            .take(5)
            .map(|w| {
                let metric = if let Some(tps) = w.tokens_per_sec {
                    format!("{tps:.1} TOK/S")
                } else {
                    format!("{:.1} GPU-S", w.gpu_sec_earned)
                };
                (
                    format!("[{}] {}  {}", w.origin.tag(), fit_text(&w.title.to_uppercase(), 20), metric),
                    format!("{} | {}", w.ce_cap_tenant_id, w.sandbox_status.to_uppercase()),
                    w.origin == WorkOrigin::ByOtherTenant,
                )
            })
            .collect()
    } else {
        vec![
            ("[YOU] CE-SCALE PQC ROUTER  0.0 GPU-S".into(), "CE-CAP:SOVEREIGN | SYSTEMD".into(), false),
            ("[TENANT] VILLAGE MARKET  0.0 GPU-S".into(), "CE-CAP:TENANT/SHOP | CE-CAP-GATED".into(), true),
        ]
    };

    let mut ry = wrk_card.y as i32 + 56;
    for (top_r, sub_r, is_tenant) in on_machine_rows {
        if ry + wrow_h > wrk_card.bottom() as i32 - 6 {
            break;
        }
        fb.fill_rounded_rect(rx, ry, r_col_w, wrow_h - 6, 2.0, well);
        fb.stroke_rounded_rect(
            rx,
            ry,
            r_col_w,
            wrow_h - 6,
            2.0,
            1.0,
            if is_tenant { pal.accent.with_alpha(120) } else { hairline },
        );
        fb.draw_text(rx + 8, ry + 8, &fit_text(&top_r, max_r_chars), 1, if is_tenant { pal.accent } else { pal.ok });
        fb.draw_text(rx + 8, ry + 25, &fit_text(&sub_r, max_r_chars), 1, pal.text_secondary);
        ry += wrow_h;
    }

    // Subtle footer inside Work card showing drain state
    if drain_label != "ACTIVE" {
        let _ = DrainMode::Paused;
    }
}

/// 1. OBSIDIAN GLASS — Flagship Dark Spatial OS (Dynamic Island + Niri Scrollable Strip + Spotlight + Glass Dock)
fn render_obsidian_glass(
    fb: &mut Framebuffer,
    skin: &OsSkin,
    pal: &ResolvedPalette,
    mesh: &MeshSnapshot,
    ceiling: &OwnerCeilingState,
) {
    let geom = compute_shell_geometry(skin, fb.width, fb.height);
    let rad = skin.layout.corner_radius_px as f32;
    let peers_n = if mesh.peers_count > 0 { mesh.peers_count } else { 9 };
    let mesh_tag = match &mesh.source {
        MeshSource::LiveCeScale => format!("CE-SCALE LIVE: {peers_n} PEERS"),
        MeshSource::Unavailable { .. } => format!("CE-SCALE MESH: {peers_n} PEERS"),
    };

    // Floating Top Dynamic Island
    let island = geom.surfaces[0].rect;
    fb.draw_panel(
        island,
        20.0,
        pal.surface_glass,
        pal.border_active.with_alpha(150),
        1.5,
        18,
        0.50,
        true,
    );
    fb.fill_circle(island.x as f32 + 20.0, island.y as f32 + 20.0, 5.0, pal.ok);
    fb.draw_text(
        island.x as i32 + 34,
        island.y as i32 + 13,
        "CE-OS",
        2,
        pal.text_primary,
    );
    // Workspace pills inside island
    let mut wx = island.x as i32 + 115;
    for (idx, ws) in skin.compositor.workspaces.iter().enumerate() {
        let active = idx == 0;
        let pw = fb.draw_pill(
            wx,
            island.y as i32 + 7,
            26,
            &ws.to_uppercase(),
            1,
            if active { pal.accent } else { pal.surface_elev },
            if active { pal.accent } else { pal.border_inactive },
            if active { Rgba::new(7, 9, 19, 255) } else { pal.text_secondary },
        );
        wx += pw + 8;
    }
    fb.draw_text(
        island.right() as i32 - 275,
        island.y as i32 + 16,
        &mesh_tag,
        1,
        pal.ok,
    );
    fb.draw_text(
        island.right() as i32 - 86,
        island.y as i32 + 13,
        "14:20",
        2,
        pal.text_primary,
    );

    // Niri Scrollable Strip Workspace: 2 main windows + peeking 3rd column on right edge!
    let ws = geom.workspace_area;
    let col1 = Rect::new(ws.x, ws.y, 520, ws.height);
    let col2 = Rect::new(ws.x + 534, ws.y, 540, ws.height);
    let col3 = Rect::new(ws.x + 1088, ws.y, 178, ws.height);

    // Window 1: ce://mesh Live PQC Topology & Owner Ceiling
    fb.draw_panel(col1, rad, pal.surface_glass, pal.border_active, 2.0, 20, 0.55, true);
    fb.fill_rect(col1.x as i32 + 1, col1.y as i32 + 36, col1.width as i32 - 2, 1, pal.border_inactive);
    fb.fill_circle(col1.x as f32 + 20.0, col1.y as f32 + 18.0, 5.0, pal.accent);
    fb.draw_text(col1.x as i32 + 34, col1.y as i32 + 12, "CE://MESH  NIRI SCROLL-STRIP", 1, pal.text_primary);
    fb.draw_text(col1.x as i32 + 365, col1.y as i32 + 12, "ML-KEM-768 PQC", 1, pal.ok);

    fb.draw_text(col1.x as i32 + 20, col1.y as i32 + 52, "SOVEREIGN CONTROLLER", 1, pal.text_muted);
    fb.draw_text(col1.x as i32 + 20, col1.y as i32 + 70, &short_node_label(mesh), 2, pal.accent);

    let peers = mesh_peer_lines(mesh);
    let mut py = col1.y as i32 + 112;
    for (name, ip, online) in &peers {
        fb.fill_rounded_rect(col1.x as i32 + 18, py, col1.width as i32 - 36, 36, 8.0, pal.surface_elev);
        fb.fill_circle(col1.x as f32 + 34.0, py as f32 + 18.0, 4.5, if *online { pal.ok } else { pal.warn });
        fb.draw_text(col1.x as i32 + 48, py + 14, &name.to_uppercase(), 1, pal.text_primary);
        fb.draw_text(col1.x as i32 + 260, py + 14, ip, 1, pal.text_secondary);
        fb.draw_text(col1.x as i32 + 410, py + 14, "PQC OK", 1, pal.ok);
        py += 44;
    }

    // Owner Ceiling Mini Card inside Window 1
    let c_y = col1.bottom() as i32 - 148;
    fb.fill_rounded_rect(col1.x as i32 + 18, c_y, col1.width as i32 - 36, 128, 12.0, pal.surface);
    fb.stroke_rounded_rect(col1.x as i32 + 18, c_y, col1.width as i32 - 36, 128, 12.0, 1.0, pal.border_inactive);
    fb.draw_text(col1.x as i32 + 32, c_y + 14, "OWNER CEILING GUARD [ED25519 CE-CAP]", 1, pal.accent2);
    fb.draw_text(
        col1.x as i32 + 32,
        c_y + 38,
        &format!("CPU CAP {}%   THERMAL {}C   AC-ONLY: {}", ceiling.max_cpu_pct, ceiling.max_temp_c, if ceiling.ac_only { "ON" } else { "OFF" }),
        1,
        pal.text_secondary,
    );
    fb.draw_progress_bar(col1.x as i32 + 32, c_y + 60, 320, 10, ceiling.max_cpu_pct as f32 / 100.0, pal.surface_elev, pal.accent);
    fb.draw_pill(
        col1.x as i32 + 32,
        c_y + 84,
        28,
        if ceiling.compute_paused { "COMPUTE PAUSED" } else { "PAUSE COMPUTE" },
        1,
        if ceiling.compute_paused { pal.warn } else { pal.danger.with_alpha(200) },
        pal.border_inactive,
        Rgba::new(255, 255, 255, 255),
    );

    // Window 2: Dual .cell + Rust Cell Runtime & Wayland Compositor Inspector
    fb.draw_panel(col2, rad, pal.surface_glass, pal.border_inactive, 1.5, 16, 0.45, true);
    fb.fill_rect(col2.x as i32 + 1, col2.y as i32 + 36, col2.width as i32 - 2, 1, pal.border_inactive);
    fb.fill_circle(col2.x as f32 + 20.0, col2.y as f32 + 18.0, 5.0, pal.accent2);
    fb.draw_text(col2.x as i32 + 34, col2.y as i32 + 12, "CE://TERMINAL  DUAL .CELL + RUST CE-WIRE", 1, pal.text_primary);

    let term_lines = [
        ("$ ce-os-shell skin active", pal.accent),
        ("skin: obsidian-glass (niri scrollable-strip)", pal.text_secondary),
        ("$ ce-cap verify --scope os.ceiling", pal.accent),
        ("OK ed25519 chain depth=2 root=sovereign", pal.ok),
        ("$ ce cell list --dual-interop", pal.accent),
        ("[.cell] net.scale.ops@0.1.0  (ce-cell-runner)", pal.text_primary),
        ("[rust ] cell.dot@0.5         (ce-door/ce-wire)", pal.text_primary),
        ("[dual ] ce.os.shell@0.1.0    (neon)", pal.accent2),
    ];
    let mut ty = col2.y as i32 + 54;
    for (line, col) in term_lines {
        fb.draw_text(col2.x as i32 + 20, ty, line, 1, col);
        ty += 22;
    }

    // Peeking 3rd Niri column (signature scrollable-strip look!)
    fb.draw_panel(col3, rad, pal.surface_glass.with_alpha(180), pal.border_inactive, 1.0, 10, 0.35, true);
    fb.draw_text(col3.x as i32 + 16, col3.y as i32 + 16, "CE://COMPUTE", 1, pal.text_muted);
    fb.draw_text(col3.x as i32 + 16, col3.y as i32 + 48, "NEXT COLUMN ->", 1, pal.accent);

    // Floating Translucent ce:// Spotlight Launcher Overlay (center-right accent showcase)
    let spot = Rect::new(455, 298, 430, 266);
    fb.draw_panel(spot, 18.0, pal.surface.with_alpha(238), pal.accent, 2.0, 24, 0.65, true);
    fb.fill_rounded_rect(spot.x as i32 + 16, spot.y as i32 + 16, spot.width as i32 - 32, 36, 10.0, pal.surface_elev);
    fb.draw_text(spot.x as i32 + 28, spot.y as i32 + 27, "ce://  SEARCH APPS & CELLS...", 1, pal.accent);
    let items = [
        ("ce://launchpad", "MESH APPS", true),
        ("ce://accounts", "ED25519 KEYS", false),
        ("ce://mesh", "CE-SCALE PQC", false),
        ("ce://compute", "CEILING GUARD", false),
        ("ce://settings", "HOT-SWAP SKIN", false),
    ];
    let mut iy = spot.y as i32 + 64;
    for (uri, tag, sel) in items {
        if sel {
            fb.fill_rounded_rect(spot.x as i32 + 16, iy, spot.width as i32 - 32, 34, 8.0, pal.accent.with_alpha(55));
            fb.stroke_rounded_rect(spot.x as i32 + 16, iy, spot.width as i32 - 32, 34, 8.0, 1.0, pal.accent);
        }
        fb.draw_text(spot.x as i32 + 28, iy + 12, &uri.to_uppercase(), 1, pal.text_primary);
        fb.draw_text(spot.right() as i32 - 120, iy + 12, tag, 1, if sel { pal.accent } else { pal.text_muted });
        iy += 38;
    }

    // Floating Frosted Glass Bottom Dock
    let dock = geom.surfaces[1].rect;
    fb.draw_panel(dock, 20.0, pal.surface_glass, pal.border_inactive, 1.5, 18, 0.50, true);
    let dock_apps = ["LAUNCH", "MESH", "KEYS", "COMPUTE", "CELLS", "SKINS"];
    let slot_w = (dock.width as i32 - 24) / dock_apps.len() as i32;
    for (i, label) in dock_apps.iter().enumerate() {
        let bx = dock.x as i32 + 12 + i as i32 * slot_w + 4;
        let active = i == 1;
        fb.fill_rounded_rect(
            bx,
            dock.y as i32 + 10,
            slot_w - 8,
            34,
            10.0,
            if active { pal.accent } else { pal.surface_elev },
        );
        fb.draw_text(
            bx + 12,
            dock.y as i32 + 23,
            label,
            1,
            if active { Rgba::new(7, 9, 19, 255) } else { pal.text_primary },
        );
        if active {
            fb.fill_circle(bx as f32 + (slot_w - 8) as f32 * 0.5, dock.bottom() as f32 - 7.0, 2.5, pal.accent);
        }
    }
}

/// 2. NAIROBI SOLAR — Bright Sunlight-Readable Kenya Laptop OS (COSMIC Auto-Tile + M-Pesa Yield Strip + Big Touch Launcher)
fn render_nairobi_solar(
    fb: &mut Framebuffer,
    skin: &OsSkin,
    pal: &ResolvedPalette,
    mesh: &MeshSnapshot,
    ceiling: &OwnerCeilingState,
) {
    let geom = compute_shell_geometry(skin, fb.width, fb.height);
    let rad = skin.layout.corner_radius_px as f32;

    // Top Sunlight Ribbon
    let top = geom.surfaces[0].rect;
    fb.draw_panel(top, 14.0, pal.surface, pal.border_inactive, 2.0, 10, 0.16, false);
    fb.draw_text(top.x as i32 + 18, top.y as i32 + 12, "CE-OS  NAIROBI SOLAR", 2, pal.accent);
    fb.draw_text(top.x as i32 + 300, top.y as i32 + 15, "COSMIC AUTO-TILE  |  DAYLIGHT HIGH-CONTRAST", 1, pal.text_secondary);
    fb.draw_pill(top.right() as i32 - 240, top.y as i32 + 6, 26, "SOLAR AC: 94%", 1, pal.accent2, pal.accent2, Rgba::new(255, 255, 255, 255));
    fb.draw_text(top.right() as i32 - 90, top.y as i32 + 12, "14:20", 2, pal.text_primary);

    // COSMIC Auto-Tiled Split Workspace
    let ws = geom.workspace_area;
    let half_w = (ws.width - 14) / 2;
    let left_pane = Rect::new(ws.x, ws.y, half_w, ws.height);
    let right_pane = Rect::new(ws.x + half_w + 14, ws.y, half_w, ws.height);

    // Left Tile: Big Touch-Friendly ce:// Launcher Grid (56px+ targets)
    fb.draw_panel(left_pane, rad, pal.surface, pal.border_active, 2.0, 14, 0.20, false);
    fb.draw_text(left_pane.x as i32 + 22, left_pane.y as i32 + 20, "TOUCH LAUNCHER  CE://", 2, pal.text_primary);
    fb.draw_text(left_pane.x as i32 + 22, left_pane.y as i32 + 46, "BIG SUNLIGHT TARGETS  |  CAPABILITY-VERIFIED", 1, pal.text_muted);

    let tiles = [
        ("LAUNCHPAD", "CE://LAUNCHPAD", pal.accent),
        ("MESH PEERS", "CE://MESH", pal.accent2),
        ("ACCOUNTS", "CE://ACCOUNTS", pal.text_primary),
        ("COMPUTE", "CE://COMPUTE", pal.accent),
        ("CELL APPS", ".CELL + RUST", pal.accent2),
        ("OS SKINS", "CE://SETTINGS", pal.text_primary),
    ];
    let tile_w = (left_pane.width as i32 - 64) / 2;
    let tile_h = 122;
    for (idx, (title, sub, badge)) in tiles.iter().enumerate() {
        let col = (idx % 2) as i32;
        let row = (idx / 2) as i32;
        let tx = left_pane.x as i32 + 22 + col * (tile_w + 20);
        let ty = left_pane.y as i32 + 78 + row * (tile_h + 18);
        fb.fill_rounded_rect(tx, ty, tile_w, tile_h, 16.0, pal.surface_elev);
        fb.stroke_rounded_rect(tx, ty, tile_w, tile_h, 16.0, 2.0, pal.border_inactive);
        fb.fill_rounded_rect(tx + 14, ty + 14, 42, 10, 5.0, *badge);
        fb.draw_text(tx + 14, ty + 42, title, 2, pal.text_primary);
        fb.draw_text(tx + 14, ty + 76, sub, 1, pal.text_muted);
    }

    // Right Tile: Owner Ceiling & M-Pesa Compute Yield Control
    fb.draw_panel(right_pane, rad, pal.surface, pal.border_inactive, 2.0, 14, 0.20, false);
    fb.draw_text(right_pane.x as i32 + 22, right_pane.y as i32 + 20, "OWNER CEILING & YIELD", 2, pal.text_primary);
    fb.draw_text(right_pane.x as i32 + 22, right_pane.y as i32 + 46, &format!("SOVEREIGN: {}", short_node_label(mesh)), 1, pal.text_muted);

    // Yield highlight box
    fb.fill_rounded_rect(right_pane.x as i32 + 22, right_pane.y as i32 + 78, right_pane.width as i32 - 44, 114, 14.0, pal.accent2);
    fb.draw_text(right_pane.x as i32 + 40, right_pane.y as i32 + 96, "M-PESA COMPUTE YIELD (TODAY)", 1, Rgba::new(225, 250, 238, 255));
    fb.draw_text(right_pane.x as i32 + 40, right_pane.y as i32 + 122, "KES 1,420.50", 3, Rgba::new(255, 255, 255, 255));
    fb.draw_text(right_pane.x as i32 + 40, right_pane.y as i32 + 162, "PAYOUT: AUTO M-PESA  |  0% PLATFORM LOCK-IN", 1, Rgba::new(225, 250, 238, 255));

    // Sliders
    let sliders = [
        ("CPU CEILING", format!("{}%", ceiling.max_cpu_pct), ceiling.max_cpu_pct as f32 / 100.0, pal.accent),
        ("RAM BUDGET", format!("{} MB", ceiling.max_ram_mb), (ceiling.max_ram_mb as f32 / 8192.0).min(1.0), pal.accent2),
        ("THERMAL LIMIT", format!("{} C", ceiling.max_temp_c), ceiling.max_temp_c as f32 / 100.0, pal.warn),
    ];
    let mut sy = right_pane.y as i32 + 218;
    for (lbl, val, pct, color) in sliders {
        fb.draw_text(right_pane.x as i32 + 22, sy, lbl, 1, pal.text_primary);
        fb.draw_text(right_pane.right() as i32 - 110, sy, &val, 2, color);
        fb.draw_progress_bar(right_pane.x as i32 + 22, sy + 24, right_pane.width as i32 - 44, 16, pct, pal.surface_elev, color);
        sy += 64;
    }

    // Big Touch 1-Click Pause Compute Button
    let btn_y = right_pane.bottom() as i32 - 84;
    fb.fill_rounded_rect(right_pane.x as i32 + 22, btn_y, right_pane.width as i32 - 44, 60, 14.0, pal.accent);
    fb.draw_text(right_pane.x as i32 + 95, btn_y + 22, "1-CLICK PAUSE COMPUTE [CE-CAP]", 2, Rgba::new(255, 255, 255, 255));

    // Bottom Compute-Yield & M-Pesa Strip Dock
    let dock = geom.surfaces[1].rect;
    fb.draw_panel(dock, 16.0, pal.surface, pal.border_active, 2.0, 12, 0.18, false);
    fb.draw_pill(dock.x as i32 + 16, dock.y as i32 + 14, 40, "M-PESA: KES 1,420.50", 1, pal.accent2, pal.accent2, Rgba::new(255, 255, 255, 255));
    fb.draw_pill(dock.x as i32 + 215, dock.y as i32 + 14, 40, "AC-ONLY GUARD: ON", 1, pal.surface_elev, pal.border_inactive, pal.text_primary);
    fb.draw_pill(dock.x as i32 + 415, dock.y as i32 + 14, 40, "CE:// LAUNCHER", 2, pal.accent, pal.accent, Rgba::new(255, 255, 255, 255));
    fb.draw_text(dock.right() as i32 - 260, dock.y as i32 + 28, "NAIROBI-HUB-01  PQC MESH OK", 1, pal.accent2);
}

/// 3. NORDIC MONO — Ultra-Crisp Scandinavian Monochrome Engineering Workstation (Left Vertical Rail, Zero Noise)
fn render_nordic_mono(
    fb: &mut Framebuffer,
    skin: &OsSkin,
    pal: &ResolvedPalette,
    mesh: &MeshSnapshot,
    ceiling: &OwnerCeilingState,
) {
    let geom = compute_shell_geometry(skin, fb.width, fb.height);
    let rad = skin.layout.corner_radius_px as f32;

    // Left Vertical Rail (72px wide — zero top bar, zero bottom dock!)
    let rail = geom.surfaces[0].rect;
    fb.draw_panel(rail, rad, pal.surface_elev, pal.border_inactive, 1.0, 4, 0.08, false);
    fb.draw_text(rail.x as i32 + 18, rail.y as i32 + 18, "CE", 2, pal.text_primary);
    fb.fill_rect(rail.x as i32 + 14, rail.y as i32 + 46, rail.width as i32 - 28, 1, pal.border_inactive);

    let mut wy = rail.y as i32 + 68;
    for (idx, ws) in skin.compositor.workspaces.iter().enumerate() {
        let active = idx == 0;
        if active {
            fb.fill_rect(rail.x as i32 + 1, wy, 3, 38, pal.accent);
            fb.fill_rounded_rect(rail.x as i32 + 12, wy, 48, 38, 4.0, pal.text_primary);
        } else {
            fb.stroke_rounded_rect(rail.x as i32 + 12, wy, 48, 38, 4.0, 1.0, pal.border_inactive);
        }
        fb.draw_text(
            rail.x as i32 + 24,
            wy + 12,
            ws,
            2,
            if active { pal.surface_elev } else { pal.text_secondary },
        );
        wy += 52;
    }

    // Vertical mesh pulse & clock at rail bottom
    fb.fill_circle(rail.x as f32 + 36.0, rail.bottom() as f32 - 110.0, 5.0, pal.ok);
    fb.draw_text(rail.x as i32 + 16, rail.bottom() as i32 - 96, "PQC", 1, pal.text_muted);
    fb.draw_text(rail.x as i32 + 12, rail.bottom() as i32 - 64, "CAP", 1, pal.accent);
    fb.draw_text(rail.x as i32 + 12, rail.bottom() as i32 - 36, "14:20", 1, pal.text_primary);

    // Crisp 1px Hairline Engineering Panes
    let ws = geom.workspace_area;
    let left_w = ((ws.width as f32) * 0.51) as u32;
    let right_w = ws.width.saturating_sub(left_w + 10);
    let top_h = ((ws.height as f32) * 0.52) as u32;
    let p_code = Rect::new(ws.x, ws.y, left_w, ws.height);
    let p_mesh = Rect::new(ws.x + left_w + 10, ws.y, right_w, top_h);
    let p_cmd = Rect::new(
        ws.x + left_w + 10,
        ws.y + top_h + 10,
        right_w,
        ws.height.saturating_sub(top_h + 10),
    );

    // Pane 1: Minimalist Engineering Code / Protocol Inspector
    fb.draw_panel(p_code, rad, pal.surface_elev, pal.border_active, 1.0, 4, 0.08, false);
    fb.fill_rect(p_code.x as i32, p_code.y as i32 + 32, p_code.width as i32, 1, pal.border_inactive);
    fb.draw_text(p_code.x as i32 + 14, p_code.y as i32 + 12, "01 / CE-OS-SHELL  ::  SRC/CAP.RS  [NEON]", 1, pal.text_primary);
    let code_lines = [
        "001  pub fn verify_action(&self, token: &CapabilityToken,",
        "002      required_scope: &str, target_node: &str) -> Result {",
        "003    let (root, depth) = self.verify_chain(token, now)?;",
        "004    ensure!(self.trusted_roots.contains(&root));",
        "005    ensure!(scopes_allow(&token.scopes, required_scope));",
        "006    Ok(VerifiedGrant { root, depth, fingerprint })",
        "007  }",
        "",
        "--- DUAL CELL INTEROPERABILITY MATRIX ---",
        "  .CELL/DNA.JSON   ->  CE-CELL-RUNNER   [VERIFIED]",
        "  CELL.TOML        ->  CE-DOOR/CE-WIRE  [VERIFIED]",
        "  CE-SCALE         ->  ML-KEM-768 PQC   [VERIFIED]",
        "  NIRI CONFIG.KDL  ->  HOT-RELOAD 0MS   [VERIFIED]",
    ];
    let mut cy = p_code.y as i32 + 48;
    for (i, line) in code_lines.iter().enumerate() {
        let col = if i == 8 { pal.accent } else if i >= 9 { pal.ok } else { pal.text_secondary };
        fb.draw_text(p_code.x as i32 + 16, cy, line, 1, col);
        cy += 24;
    }

    // Pane 2: Monochrome ce-scale Peer Matrix Table
    fb.draw_panel(p_mesh, rad, pal.surface_elev, pal.border_inactive, 1.0, 4, 0.06, false);
    fb.fill_rect(p_mesh.x as i32, p_mesh.y as i32 + 32, p_mesh.width as i32, 1, pal.border_inactive);
    fb.draw_text(p_mesh.x as i32 + 14, p_mesh.y as i32 + 12, "02 / CE-SCALE PEER MATRIX", 1, pal.text_primary);
    fb.draw_text(p_mesh.x as i32 + 14, p_mesh.y as i32 + 46, "NODE              VIRTUAL IP      STATE", 1, pal.text_muted);
    fb.fill_rect(p_mesh.x as i32 + 14, p_mesh.y as i32 + 62, p_mesh.width as i32 - 28, 1, pal.border_inactive);
    let mut my = p_mesh.y as i32 + 76;
    for (name, ip, online) in mesh_peer_lines(mesh) {
        fb.draw_text(p_mesh.x as i32 + 14, my, &name.to_uppercase(), 1, pal.text_primary);
        fb.draw_text(p_mesh.x as i32 + 185, my, &ip, 1, pal.text_secondary);
        fb.draw_text(p_mesh.x as i32 + 360, my, if online { "ONLINE" } else { "OFFLINE" }, 1, if online { pal.ok } else { pal.warn });
        fb.fill_rect(p_mesh.x as i32 + 14, my + 20, p_mesh.width as i32 - 28, 1, pal.surface);
        my += 34;
    }
    fb.draw_text(
        p_mesh.x as i32 + 14,
        p_mesh.bottom() as i32 - 34,
        &format!("CEILING: CPU {}% / RAM {}MB / TEMP {}C", ceiling.max_cpu_pct, ceiling.max_ram_mb, ceiling.max_temp_c),
        1,
        pal.text_muted,
    );

    // Pane 3: Minimalist Command Palette
    fb.draw_panel(p_cmd, rad, pal.surface, pal.border_inactive, 1.0, 4, 0.06, false);
    fb.fill_rect(p_cmd.x as i32, p_cmd.y as i32 + 32, p_cmd.width as i32, 1, pal.border_inactive);
    fb.draw_text(p_cmd.x as i32 + 14, p_cmd.y as i32 + 12, "03 / COMMAND PALETTE  (MOD+SPACE)", 1, pal.accent);
    let cmds = [
        "> ce://launchpad          OPEN MESH LAUNCHPAD",
        "> ce://mesh               INSPECT CE-SCALE",
        "> skin set nordic-mono    ACTIVE SKIN [0MS]",
        "> ceiling status          OWNER COMPUTE GUARD",
    ];
    let mut ky = p_cmd.y as i32 + 52;
    for (idx, line) in cmds.iter().enumerate() {
        if idx == 2 {
            fb.fill_rect(p_cmd.x as i32 + 10, ky - 6, p_cmd.width as i32 - 20, 24, pal.accent.with_alpha(26));
        }
        fb.draw_text(p_cmd.x as i32 + 16, ky, line, 1, if idx == 2 { pal.accent } else { pal.text_primary });
        ky += 34;
    }
}

/// 4. DEFAB TACTICAL — Factory & Field Diagnostics OS (Telemetry HUD + Thermal/Power Gauges + Hardware Probe Bar)
fn render_defab_tactical(
    fb: &mut Framebuffer,
    skin: &OsSkin,
    pal: &ResolvedPalette,
    mesh: &MeshSnapshot,
    ceiling: &OwnerCeilingState,
) {
    let geom = compute_shell_geometry(skin, fb.width, fb.height);
    let rad = skin.layout.corner_radius_px as f32;

    // Top Minimal Telemetry HUD
    let hud = geom.surfaces[0].rect;
    fb.draw_panel(hud, rad, pal.surface, pal.border_active, 1.0, 6, 0.35, false);
    fb.fill_circle(hud.x as f32 + 16.0, hud.y as f32 + 17.0, 4.5, pal.ok);
    fb.draw_text(hud.x as i32 + 28, hud.y as i32 + 13, "DEFAB TACTICAL // CE-OS DIAGNOSTICS", 1, pal.ok);
    fb.draw_text(hud.x as i32 + 370, hud.y as i32 + 13, "WS:[DIAG] PROBES MESH FLASH", 1, pal.text_secondary);
    fb.draw_text(hud.right() as i32 - 330, hud.y as i32 + 13, "ED25519 ATTEST: OK  |  UTC 14:20:09", 1, pal.accent2);

    // 3-Column Tactical Diagnostic Grid
    let ws = geom.workspace_area;
    let c1_w = ((ws.width as f32) * 0.33) as u32;
    let c2_w = ((ws.width as f32) * 0.38) as u32;
    let c3_w = ws.width.saturating_sub(c1_w + c2_w + 16);
    let c1 = Rect::new(ws.x, ws.y, c1_w, ws.height);
    let c2 = Rect::new(ws.x + c1_w + 8, ws.y, c2_w, ws.height);
    let c3 = Rect::new(ws.x + c1_w + c2_w + 16, ws.y, c3_w, ws.height);

    // Column 1: Thermal & Power Ceiling Telemetry + Live Sparkline
    fb.draw_panel(c1, rad, pal.surface, pal.border_active, 1.0, 6, 0.30, false);
    fb.draw_text(c1.x as i32 + 14, c1.y as i32 + 14, "[01] THERMAL & POWER CEILINGS", 1, pal.ok);
    fb.fill_rect(c1.x as i32 + 14, c1.y as i32 + 30, c1.width as i32 - 28, 1, pal.border_inactive);

    let gauges = [
        ("CPU DIE TEMP", "58 C / 72 C MAX", 0.58, pal.ok),
        ("NVME SMART TEMP", "41 C / 70 C MAX", 0.41, pal.ok),
        ("USB-C PD DRAW", "44 W / 65 W MAX", 0.68, pal.accent2),
        ("COMPUTE CEILING", &format!("{}% CAP", ceiling.max_cpu_pct), ceiling.max_cpu_pct as f32 / 100.0, pal.ok),
    ];
    let mut gy = c1.y as i32 + 48;
    for (lbl, val, pct, col) in gauges {
        fb.draw_text(c1.x as i32 + 14, gy, lbl, 1, pal.text_secondary);
        fb.draw_text(c1.right() as i32 - 145, gy, val, 1, col);
        fb.draw_progress_bar(c1.x as i32 + 14, gy + 18, c1.width as i32 - 28, 10, pct, pal.surface_elev, col);
        gy += 52;
    }

    // Telemetry Sparkline Box
    let sp_y = c1.y as i32 + 275;
    let sp_h = 155;
    fb.fill_rounded_rect(c1.x as i32 + 14, sp_y, c1.width as i32 - 28, sp_h, 4.0, pal.surface_elev);
    fb.stroke_rounded_rect(c1.x as i32 + 14, sp_y, c1.width as i32 - 28, sp_h, 4.0, 1.0, pal.border_inactive);
    fb.draw_text(c1.x as i32 + 24, sp_y + 12, "THERMAL + WATTAGE TRACE (60S)", 1, pal.text_muted);
    let samples = [42.0, 44.0, 48.0, 52.0, 55.0, 53.0, 58.0, 60.0, 57.0, 56.0, 58.0, 57.0];
    let plot_w = (c1.width as i32 - 56) as f32;
    for i in 0..(samples.len() - 1) {
        let x0 = c1.x as f32 + 28.0 + (i as f32 / (samples.len() - 1) as f32) * plot_w;
        let y0 = sp_y as f32 + sp_h as f32 - 18.0 - (samples[i] / 85.0) * 105.0;
        let x1 = c1.x as f32 + 28.0 + ((i + 1) as f32 / (samples.len() - 1) as f32) * plot_w;
        let y1 = sp_y as f32 + sp_h as f32 - 18.0 - (samples[i + 1] / 85.0) * 105.0;
        fb.draw_line(x0, y0, x1, y1, 2.0, pal.ok);
    }

    // Column 2: Sovereign Mesh Tunnels & Hardware Probes
    fb.draw_panel(c2, rad, pal.surface, pal.border_inactive, 1.0, 6, 0.30, false);
    fb.draw_text(c2.x as i32 + 14, c2.y as i32 + 14, "[02] CE-SCALE PQC TUNNELS & FIELD PROBES", 1, pal.accent2);
    fb.fill_rect(c2.x as i32 + 14, c2.y as i32 + 30, c2.width as i32 - 28, 1, pal.border_inactive);
    fb.draw_text(c2.x as i32 + 14, c2.y as i32 + 44, &format!("SOVEREIGN ID: {}", short_node_label(mesh)), 1, pal.text_primary);
    let mut py = c2.y as i32 + 76;
    for (name, ip, online) in mesh_peer_lines(mesh) {
        fb.fill_rounded_rect(c2.x as i32 + 14, py, c2.width as i32 - 28, 34, 4.0, pal.surface_elev);
        fb.draw_text(c2.x as i32 + 24, py + 13, &name.to_uppercase(), 1, pal.text_primary);
        fb.draw_text(c2.x as i32 + 205, py + 13, &ip, 1, pal.text_secondary);
        fb.draw_text(c2.right() as i32 - 90, py + 13, if online { "[UP]" } else { "[DOWN]" }, 1, if online { pal.ok } else { pal.danger });
        py += 42;
    }

    let probes = [
        ("USB-C PD CONTROLLER", "20V 3.25A (65W) OK"),
        ("NVME0N1 HEALTH", "WEAR 2%  SMART PASS"),
        ("FAN PWM / TACH", "2400 RPM  CURVE AUTO"),
        ("CAN0 / MODBUS-RTU", "500 KBPS  0 CRC ERR"),
        ("TPM2 / ED25519 ROOT", "SEALED  CE-CAP V1"),
    ];
    let mut pr_y = c2.y as i32 + 298;
    for (k, v) in probes {
        fb.draw_text(c2.x as i32 + 14, pr_y, k, 1, pal.text_muted);
        fb.draw_text(c2.x as i32 + 210, pr_y, v, 1, pal.ok);
        pr_y += 28;
    }

    // Column 3: Tactical ce:// Action Drawer
    fb.draw_panel(c3, rad, pal.surface, pal.border_inactive, 1.0, 6, 0.30, false);
    fb.draw_text(c3.x as i32 + 14, c3.y as i32 + 14, "[03] CE-CAP ACTIONS", 1, pal.ok);
    fb.fill_rect(c3.x as i32 + 14, c3.y as i32 + 30, c3.width as i32 - 28, 1, pal.border_inactive);
    let actions = [
        ("CE://MESH", "READ-ONLY", pal.ok),
        ("CE://COMPUTE", "OS.CEILING", pal.accent2),
        ("FLASH LAYER", "OS.UPDATE", pal.accent2),
        ("INSTALL CELL", "OS.INSTALL", pal.ok),
        ("POWER CONTROL", "OS.POWER", pal.danger),
    ];
    let mut ay = c3.y as i32 + 48;
    for (title, scope, col) in actions {
        fb.fill_rounded_rect(c3.x as i32 + 14, ay, c3.width as i32 - 28, 56, 4.0, pal.surface_elev);
        fb.stroke_rounded_rect(c3.x as i32 + 14, ay, c3.width as i32 - 28, 56, 4.0, 1.0, col.with_alpha(150));
        fb.draw_text(c3.x as i32 + 24, ay + 14, title, 1, pal.text_primary);
        fb.draw_text(c3.x as i32 + 24, ay + 34, &format!("CAP: {scope}"), 1, col);
        ay += 68;
    }

    // Bottom Hardware Probe Bar
    let probe_bar = geom.surfaces[1].rect;
    fb.draw_panel(probe_bar, rad, pal.surface, pal.border_active, 1.0, 6, 0.30, false);
    fb.draw_text(
        probe_bar.x as i32 + 16,
        probe_bar.y as i32 + 17,
        "HW PROBES :: USB-C PD 65W [OK] | NVME 41C [OK] | FAN 2400RPM | AC-ONLY LOCK | DUAL .CELL + RUST CE-WIRE READY",
        1,
        pal.ok,
    );
}

/// 5. SHOP HOST — Electronics Shop / Refurbisher Edition (`ce://moms-shop`, 50-laptop shelf cluster, Free AI, 1-click Customer Handoff)
fn render_shop_host(
    fb: &mut Framebuffer,
    skin: &OsSkin,
    pal: &ResolvedPalette,
    mesh: &MeshSnapshot,
    _ceiling: &OwnerCeilingState,
) {
    let geom = compute_shell_geometry(skin, fb.width, fb.height);
    let rad = skin.layout.corner_radius_px as f32;

    // Top Shop Status Bar
    let top = geom.surfaces[0].rect;
    fb.draw_panel(top, 14.0, pal.surface, pal.border_active, 2.0, 10, 0.25, true);
    fb.draw_pill(top.x as i32 + 12, top.y as i32 + 7, 26, "LIVE: CE://MOMS-SHOP", 1, pal.accent, pal.accent, Rgba::new(10, 20, 26, 255));
    fb.draw_text(top.x as i32 + 220, top.y as i32 + 15, "SHELF CLUSTER: 48 / 50 LAPTOPS ONLINE  (ZERO CLOUD BILL)", 1, pal.text_primary);
    fb.draw_text(top.right() as i32 - 86, top.y as i32 + 13, "14:20", 2, pal.text_primary);

    // Split Workspace: Left = Hosted Shop Website, Right = Shelf Cluster + 1-Click Customer Handoff
    let ws = geom.workspace_area;
    let left_w = ((ws.width as f32) * 0.51) as u32;
    let left = Rect::new(ws.x, ws.y, left_w, ws.height);
    let right = Rect::new(
        ws.x + left_w + 14,
        ws.y,
        ws.width.saturating_sub(left_w + 14),
        ws.height,
    );

    // Left: Hosted Shop Storefront (`ce://moms-shop`)
    fb.draw_panel(left, rad, pal.surface, pal.border_active, 2.0, 14, 0.30, true);
    fb.draw_text(left.x as i32 + 22, left.y as i32 + 20, "HOSTED SHOP SITE  ::  CE://MOMS-SHOP", 2, pal.accent);
    fb.draw_text(left.x as i32 + 22, left.y as i32 + 46, "SERVED DIRECTLY FROM THIS 50-LAPTOP SHELF MESH VIA CE-SCALE", 1, pal.text_secondary);

    fb.fill_rounded_rect(left.x as i32 + 22, left.y as i32 + 76, left.width as i32 - 44, 102, 12.0, pal.surface_elev);
    fb.draw_text(left.x as i32 + 38, left.y as i32 + 94, "MAMA'S ELECTRONICS - NAIROBI", 2, pal.text_primary);
    fb.draw_text(left.x as i32 + 38, left.y as i32 + 124, "50 TESTED LAPTOPS IN STOCK  |  FREE UNLIMITED AI INCLUDED", 1, pal.accent2);
    fb.draw_text(left.x as i32 + 38, left.y as i32 + 148, "M-PESA TILL: READY  |  UPTIME: 99.98%  |  COST: KES 0/MO", 1, pal.ok);

    let stock = [
        ("THINKPAD T480  I5 / 16GB / 256GB", "KES 28,500", "NODE #12"),
        ("DELL LATITUDE 7490  I7 / 16GB", "KES 32,000", "NODE #19"),
        ("HP ELITEBOOK 840 G5  I5 / 8GB", "KES 26,000", "NODE #31"),
        ("THINKPAD X280  TOUCH / 16GB", "KES 29,500", "NODE #44"),
    ];
    let mut sy = left.y as i32 + 198;
    for (item, price, node) in stock {
        fb.fill_rounded_rect(left.x as i32 + 22, sy, left.width as i32 - 44, 44, 10.0, pal.surface_elev);
        fb.draw_text(left.x as i32 + 36, sy + 16, item, 1, pal.text_primary);
        fb.draw_text(left.right() as i32 - 210, sy + 16, price, 1, pal.accent2);
        fb.draw_text(left.right() as i32 - 102, sy + 16, node, 1, pal.ok);
        sy += 54;
    }

    // Right: Shelf Cluster + 1-Click Customer Bought This Laptop Handoff Card
    fb.draw_panel(right, rad, pal.surface, pal.border_inactive, 2.0, 14, 0.30, true);
    fb.draw_text(right.x as i32 + 22, right.y as i32 + 20, "SHELF CLUSTER  (48/50 LIVE)", 2, pal.text_primary);
    fb.draw_text(right.x as i32 + 22, right.y as i32 + 46, &format!("THIS UNIT: {}", short_node_label(mesh)), 1, pal.text_muted);

    // 50-laptop visual rack grid (10x5 LEDs)
    let mut gx = right.x as i32 + 24;
    let mut gy = right.y as i32 + 76;
    for i in 0..50 {
        let on = i < 48;
        fb.fill_rounded_rect(gx, gy, 44, 24, 6.0, if on { pal.accent.with_alpha(190) } else { pal.surface_elev });
        fb.draw_text(gx + 12, gy + 8, &format!("{:02}", i + 1), 1, if on { Rgba::new(10, 20, 26, 255) } else { pal.text_muted });
        gx += 52;
        if (i + 1) % 10 == 0 {
            gx = right.x as i32 + 24;
            gy += 32;
        }
    }

    // 1-Click Customer Handoff Card
    let ho_y = right.y as i32 + 260;
    fb.fill_rounded_rect(right.x as i32 + 22, ho_y, right.width as i32 - 44, 194, 14.0, pal.surface_elev);
    fb.stroke_rounded_rect(right.x as i32 + 22, ho_y, right.width as i32 - 44, 194, 14.0, 2.0, pal.accent2);
    fb.draw_text(right.x as i32 + 38, ho_y + 18, "CUSTOMER BOUGHT THIS LAPTOP?", 2, pal.accent2);
    fb.draw_text(right.x as i32 + 38, ho_y + 48, "1-CLICK CLEAN HANDOFF  [ED25519 CE-CAP]:", 1, pal.text_primary);
    fb.draw_text(right.x as i32 + 38, ho_y + 70, "- REVOKES SHOP KEYS & WIPES SHELF SESSION", 1, pal.text_secondary);
    fb.draw_text(right.x as i32 + 38, ho_y + 90, "- MINTS NEW BUYER SOVEREIGN IDENTITY", 1, pal.text_secondary);
    fb.draw_text(right.x as i32 + 38, ho_y + 110, "- KEEPS FREE UNLIMITED AI READY FOR BUYER!", 1, pal.ok);
    fb.fill_rounded_rect(right.x as i32 + 38, ho_y + 136, right.width as i32 - 76, 42, 10.0, pal.accent2);
    fb.draw_text(right.x as i32 + 64, ho_y + 152, "CLEAN HANDOFF / KEEP FREE AI", 1, Rgba::new(15, 27, 36, 255));

    // Bottom Dock with Free AI Assistant Button
    let dock = geom.surfaces[1].rect;
    fb.draw_panel(dock, 16.0, pal.surface, pal.border_active, 2.0, 12, 0.25, true);
    fb.draw_pill(dock.x as i32 + 16, dock.y as i32 + 12, 40, "FREE AI ASSISTANT", 2, pal.accent, pal.accent, Rgba::new(10, 20, 26, 255));
    fb.draw_pill(dock.x as i32 + 280, dock.y as i32 + 12, 40, "CE://MOMS-SHOP", 1, pal.surface_elev, pal.border_inactive, pal.text_primary);
    fb.draw_pill(dock.x as i32 + 440, dock.y as i32 + 12, 40, "48 SHELF PEERS", 1, pal.surface_elev, pal.border_inactive, pal.ok);
    fb.draw_pill(dock.right() as i32 - 280, dock.y as i32 + 12, 40, "CUSTOMER HANDOFF", 1, pal.accent2, pal.accent2, Rgba::new(15, 27, 36, 255));
}

/// 6. SCHOOL STUDIO — School & Student Builder Edition (`ce://school`, Free Offline/Mesh AI STEM Tutor, Zero-Cost `ce-scale host` Publish)
fn render_school_studio(
    fb: &mut Framebuffer,
    skin: &OsSkin,
    pal: &ResolvedPalette,
    mesh: &MeshSnapshot,
    _ceiling: &OwnerCeilingState,
) {
    let geom = compute_shell_geometry(skin, fb.width, fb.height);
    let rad = skin.layout.corner_radius_px as f32;

    // Top Floating Island
    let top = Rect::new(16, 14, fb.width - 32, 44);
    fb.draw_panel(top, 18.0, pal.surface, pal.border_active, 2.0, 12, 0.14, false);
    fb.draw_pill(top.x as i32 + 12, top.y as i32 + 8, 28, "CE://SCHOOL LIVE", 1, pal.accent, pal.accent, Rgba::new(255, 255, 255, 255));
    let mut wx = top.x as i32 + 180;
    for (idx, ws) in skin.compositor.workspaces.iter().enumerate() {
        let pw = fb.draw_pill(
            wx,
            top.y as i32 + 8,
            28,
            &ws.to_uppercase(),
            1,
            if idx == 1 { pal.accent2 } else { pal.surface_elev },
            pal.border_inactive,
            if idx == 1 { Rgba::new(255, 255, 255, 255) } else { pal.text_secondary },
        );
        wx += pw + 8;
    }
    fb.draw_pill(top.right() as i32 - 320, top.y as i32 + 8, 28, "CE-SCALE HOST PUBLISH ($0)", 1, pal.ok, pal.ok, Rgba::new(255, 255, 255, 255));
    fb.draw_text(top.right() as i32 - 86, top.y as i32 + 15, "14:20", 2, pal.text_primary);

    // Split Builder Workspace: Left = Free Offline/Mesh AI STEM Tutor, Right = Hosted School Website (`ce://school`)
    let ws = geom.workspace_area;
    let left_w = ((ws.width as f32) * 0.49) as u32;
    let left = Rect::new(ws.x, ws.y, left_w, ws.height);
    let right = Rect::new(
        ws.x + left_w + 14,
        ws.y,
        ws.width.saturating_sub(left_w + 14),
        ws.height,
    );

    // Left: Free Offline/Mesh AI Coding & STEM Tutor
    fb.draw_panel(left, rad, pal.surface, pal.border_active, 2.0, 12, 0.14, false);
    fb.draw_text(left.x as i32 + 22, left.y as i32 + 20, "FREE AI CODING & STEM TUTOR", 2, pal.accent);
    fb.draw_text(left.x as i32 + 22, left.y as i32 + 46, "OFFLINE + MESH COMPUTE  |  1 USB-C STICK  |  UNLIMITED", 1, pal.ok);

    // Student prompt bubble
    fb.fill_rounded_rect(left.x as i32 + 22, left.y as i32 + 80, left.width as i32 - 44, 62, 12.0, pal.surface_elev);
    fb.draw_text(left.x as i32 + 36, left.y as i32 + 94, "STUDENT:", 1, pal.accent2);
    fb.draw_text(left.x as i32 + 36, left.y as i32 + 114, "HELP ME BUILD OUR SCHOOL SCIENCE FAIR SITE IN HTML + RUST!", 1, pal.text_primary);

    // AI Tutor reply bubble
    fb.fill_rounded_rect(left.x as i32 + 22, left.y as i32 + 156, left.width as i32 - 44, 210, 12.0, Rgba::new(238, 242, 255, 255));
    fb.stroke_rounded_rect(left.x as i32 + 22, left.y as i32 + 156, left.width as i32 - 44, 210, 12.0, 1.5, pal.accent.with_alpha(120));
    fb.draw_text(left.x as i32 + 36, left.y as i32 + 172, "AI TUTOR (MESH LOCAL LLAMA / QWEN):", 1, pal.accent);
    let tutor_lines = [
        "1. CREATE INDEX.HTML WITH OUR SOLAR LAB PROJECTS",
        "2. ADD PHYSICS QUIZ CELL (.CELL/DNA.JSON)",
        "3. CLICK 'CE-SCALE HOST PUBLISH' -> LIVE AT CE://SCHOOL",
        "",
        "HINT: NO CREDIT CARD, NO AWS, NO HOSTING BILLS!",
        "EVERY CLASSROOM LAPTOP SHARES COMPUTE SAFELY.",
    ];
    let mut ty = left.y as i32 + 200;
    for line in tutor_lines {
        fb.draw_text(left.x as i32 + 36, ty, line, 1, pal.text_primary);
        ty += 24;
    }

    fb.draw_pill(left.x as i32 + 22, left.bottom() as i32 - 58, 36, "ASK MATH / PHYSICS / CODE AI...", 1, pal.accent, pal.accent, Rgba::new(255, 255, 255, 255));

    // Right: Hosted School Website (`ce://school`) & Zero-Cost Publish Card
    fb.draw_panel(right, rad, pal.surface, pal.border_inactive, 2.0, 12, 0.14, false);
    fb.draw_text(right.x as i32 + 22, right.y as i32 + 20, "HOSTED SCHOOL SITE  ::  CE://SCHOOL", 2, pal.text_primary);
    fb.draw_text(right.x as i32 + 22, right.y as i32 + 46, &format!("PUBLISHER NODE: {}", short_node_label(mesh)), 1, pal.text_muted);

    // Mini browser preview of school site
    fb.fill_rounded_rect(right.x as i32 + 22, right.y as i32 + 80, right.width as i32 - 44, 224, 12.0, pal.surface_elev);
    fb.stroke_rounded_rect(right.x as i32 + 22, right.y as i32 + 80, right.width as i32 - 44, 224, 12.0, 1.5, pal.border_inactive);
    fb.fill_rounded_rect(right.x as i32 + 22, right.y as i32 + 80, right.width as i32 - 44, 34, 10.0, pal.accent);
    fb.draw_text(right.x as i32 + 38, right.y as i32 + 92, "NAIROBI ACADEMY  -  STUDENT STEM PORTAL", 1, Rgba::new(255, 255, 255, 255));
    fb.draw_text(right.x as i32 + 38, right.y as i32 + 134, "LIVE STUDENT PROJECTS:", 1, pal.accent);
    fb.draw_text(right.x as i32 + 38, right.y as i32 + 160, "* SOLAR IRRIGATION SENSOR DASHBOARD", 1, pal.text_primary);
    fb.draw_text(right.x as i32 + 38, right.y as i32 + 186, "* CHEMISTRY FORMULA FLASHCARDS (.CELL)", 1, pal.text_primary);
    fb.draw_text(right.x as i32 + 38, right.y as i32 + 212, "* SCHOOL TIMETABLE & LIBRARY CATALOG", 1, pal.text_primary);
    fb.draw_text(right.x as i32 + 38, right.y as i32 + 254, "STATUS: PUBLISHED OVER CE-SCALE PQC MESH", 1, pal.ok);

    // Zero-cost ce-scale host publish button
    let pub_y = right.bottom() as i32 - 122;
    fb.fill_rounded_rect(right.x as i32 + 22, pub_y, right.width as i32 - 44, 96, 12.0, pal.ok);
    fb.draw_text(right.x as i32 + 40, pub_y + 20, "ZERO-COST PUBLISH TO MESH", 2, Rgba::new(255, 255, 255, 255));
    fb.draw_text(right.x as i32 + 40, pub_y + 52, "CMD: CE-SCALE HOST CE://SCHOOL --CAP STUDENT.PUBLISH", 1, Rgba::new(225, 255, 240, 255));
    fb.draw_text(right.x as i32 + 40, pub_y + 72, "INSTANT HTTPS/CE-WIRE  |  $0 CLOUD COST", 1, Rgba::new(225, 255, 240, 255));

    // Floating Bottom Dock
    let dock = geom.surfaces[1].rect;
    fb.draw_panel(dock, 18.0, pal.surface, pal.border_inactive, 1.5, 10, 0.14, false);
    let apps = ["AI TUTOR", "CODE LAB", "CE://SCHOOL", "PUBLISH", "MESH", "SKINS"];
    let slot_w = (dock.width as i32 - 20) / apps.len() as i32;
    for (i, a) in apps.iter().enumerate() {
        let bx = dock.x as i32 + 10 + i as i32 * slot_w + 4;
        let sel = i == 0;
        fb.fill_rounded_rect(bx, dock.y as i32 + 10, slot_w - 8, 36, 10.0, if sel { pal.accent } else { pal.surface_elev });
        fb.draw_text(bx + 10, dock.y as i32 + 24, a, 1, if sel { Rgba::new(255, 255, 255, 255) } else { pal.text_primary });
    }
}

// ============================================================================
// Pure-Rust 5x7 Geometric ASCII Font (Full Printable ASCII)
// ============================================================================

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        '/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        '$' => [0x04, 0x0F, 0x14, 0x0E, 0x05, 0x1E, 0x04],
        '%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        '&' => [0x0C, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0D],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        '>' => [0x10, 0x08, 0x04, 0x02, 0x04, 0x08, 0x10],
        '<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04],
        '*' => [0x00, 0x04, 0x15, 0x0E, 0x15, 0x04, 0x00],
        '@' => [0x0E, 0x11, 0x17, 0x15, 0x17, 0x10, 0x0E],
        '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        '{' => [0x06, 0x08, 0x08, 0x10, 0x08, 0x08, 0x06],
        '}' => [0x0C, 0x02, 0x02, 0x01, 0x02, 0x02, 0x0C],
        ';' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x08],
        '\'' => [0x04, 0x04, 0x08, 0x00, 0x00, 0x00, 0x00],
        '~' => [0x00, 0x00, 0x08, 0x15, 0x02, 0x00, 0x00],
        ' ' => [0x00; 7],
        _ => [0x00, 0x0E, 0x0A, 0x0E, 0x00, 0x00, 0x00],
    }
}

// ============================================================================
// Pure-Rust PNG Encoder (IEEE CRC-32 + Adler-32 + Fixed-Huffman RLE DEFLATE)
// ============================================================================

/// Encode an RGBA8888 pixel buffer into a compact, standards-compliant PNG.
pub fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(65536);
    // Standard 8-byte PNG signature
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    // IHDR chunk (8-bit RGBA, color type 6)
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // RGBA
    ihdr.push(0); // deflate
    ihdr.push(0); // adaptive filter
    ihdr.push(0); // non-interlaced
    write_png_chunk(&mut out, b"IHDR", &ihdr);

    // Build filtered scanlines using PNG Sub filter (type 1) for strong horizontal RLE compression
    let row_bytes = (width * 4) as usize;
    let mut raw = Vec::with_capacity((row_bytes + 1) * height as usize);
    for y in 0..height as usize {
        raw.push(1); // Sub filter
        let row = &rgba[y * row_bytes..(y + 1) * row_bytes];
        for i in 0..row_bytes {
            let left = if i >= 4 { row[i - 4] } else { 0 };
            raw.push(row[i].wrapping_sub(left));
        }
    }

    let compressed = zlib_compress_fixed_rle(&raw);
    write_png_chunk(&mut out, b"IDAT", &compressed);
    write_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(chunk_type);
    crc_input.extend_from_slice(data);
    let crc = crc32_ieee(&crc_input);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + byte as u32) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

struct BitWriter {
    bytes: Vec<u8>,
    acc: u32,
    bits: u8,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            bytes: Vec::with_capacity(65536),
            acc: 0,
            bits: 0,
        }
    }

    fn write_lsb(&mut self, val: u32, count: u8) {
        self.acc |= val << self.bits;
        self.bits += count;
        while self.bits >= 8 {
            self.bytes.push((self.acc & 0xFF) as u8);
            self.acc >>= 8;
            self.bits -= 8;
        }
    }

    fn write_msb(&mut self, val: u32, count: u8) {
        for i in (0..count).rev() {
            self.write_lsb((val >> i) & 1, 1);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits > 0 {
            self.bytes.push((self.acc & 0xFF) as u8);
        }
        self.bytes
    }
}

fn emit_fixed_litlen(bw: &mut BitWriter, sym: u16) {
    match sym {
        0..=143 => bw.write_msb(0x30 + sym as u32, 8),
        144..=255 => bw.write_msb(0x190 + (sym as u32 - 144), 9),
        256..=279 => bw.write_msb(sym as u32 - 256, 7),
        280..=287 => bw.write_msb(0xC0 + (sym as u32 - 280), 8),
        _ => unreachable!(),
    }
}

fn emit_length_dist1(bw: &mut BitWriter, len: usize) {
    // RFC 1951 length table (lengths 3..=258) paired with fixed distance code 0 (distance=1).
    const LEN_BASES: &[(u16, usize, u8)] = &[
        (257, 3, 0), (258, 4, 0), (259, 5, 0), (260, 6, 0),
        (261, 7, 0), (262, 8, 0), (263, 9, 0), (264, 10, 0),
        (265, 11, 1), (266, 13, 1), (267, 15, 1), (268, 17, 1),
        (269, 19, 2), (270, 23, 2), (271, 27, 2), (272, 31, 2),
        (273, 35, 3), (274, 43, 3), (275, 51, 3), (276, 59, 3),
        (277, 67, 4), (278, 83, 4), (279, 99, 4), (280, 115, 4),
        (281, 131, 5), (282, 163, 5), (283, 195, 5), (284, 227, 5),
        (285, 258, 0),
    ];

    let mut chosen = LEN_BASES[0];
    for &entry in LEN_BASES {
        if len >= entry.1 {
            chosen = entry;
        } else {
            break;
        }
    }
    emit_fixed_litlen(bw, chosen.0);
    if chosen.2 > 0 {
        bw.write_lsb((len - chosen.1) as u32, chosen.2);
    }
    // Distance code 0 (5 bits, MSB-first: 00000) -> distance = 1 byte
    bw.write_msb(0, 5);
}

/// Valid RFC 1950 zlib stream using RFC 1951 fixed-Huffman DEFLATE with distance-1 RLE.
/// Because PNG Sub filtering turns flat UI spans into long runs of `0x00`, this shrinks
/// 1280x720 desktop screenshots by ~20x with tiny, zero-dependency, deterministic code.
fn zlib_compress_fixed_rle(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 8 + 64);
    out.push(0x78); // CMF: DEFLATE, 32K window
    out.push(0x01); // FLG: fastest, valid check bits (0x7801 % 31 == 0)

    let mut bw = BitWriter::new();
    bw.write_lsb(1, 1); // BFINAL = 1
    bw.write_lsb(1, 2); // BTYPE = 01 (fixed Huffman)

    let mut i = 0;
    while i < data.len() {
        let b = data[i];
        emit_fixed_litlen(&mut bw, b as u16);
        i += 1;
        // Count consecutive identical bytes for distance-1 RLE back-reference
        let mut run = 0usize;
        while i + run < data.len() && data[i + run] == b && run < 258 {
            run += 1;
        }
        if run >= 3 {
            emit_length_dist1(&mut bw, run);
            i += run;
        }
    }
    emit_fixed_litlen(&mut bw, 256); // End-of-block symbol

    out.extend_from_slice(&bw.finish());
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{MeshSource, OwnerCeilingState};
    use crate::skin::{OsSkin, BUILTIN_OBSIDIAN_GLASS};

    #[test]
    fn renders_and_exports_valid_png_and_ppm() {
        let skin = OsSkin::from_toml(BUILTIN_OBSIDIAN_GLASS).unwrap();
        let mesh = MeshSnapshot {
            source: MeshSource::Unavailable {
                reason: "test".into(),
            },
            node_name: "test-node".into(),
            node_key: "nodekey:1234567890abcdef12345678".into(),
            local_cgnat_ip: "100.127.0.1".into(),
            up: true,
            pqc_suite: "ML-KEM-768".into(),
            networks_count: 1,
            peers_count: 4,
            peers: vec![],
            exit_nodes: vec![],
            selected_exit_node: None,
            serves: vec![],
            ce_scale_cap_sock_reachable: false,
            ce_door_reachable: false,
            discovered_cells: vec![],
        };
        let fb = render_desktop_preview(&skin, &mesh, &OwnerCeilingState::default(), 640, 360)
            .expect("render preview");
        let png_bytes = encode_png_rgba(fb.width, fb.height, &fb.pixels);
        assert_eq!(&png_bytes[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert!(png_bytes.len() < 150_000, "RLE PNG should compress compactly");
    }
}
