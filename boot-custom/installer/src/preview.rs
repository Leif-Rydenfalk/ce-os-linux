//! [neon] author: neon
//! Real pixel-accurate 1280x720 RGBA PNG preview renderer & GRUB2/Plymouth PNG sprite
//! synthesizer (`src/preview.rs`).
//!
//! Pure Rust software 2D rasterizer + RFC 2083 lossless RGBA PNG encoder (via `flate2` +
//! `crc32fast`, zero external image crate bloat). Produces:
//! - `01-grub-boot.png` (1280x720 custom obsidian GRUB2 screen)
//! - `02-plymouth-splash.png` (1280x720 animated orbital Plymouth boot splash)
//! - `03-installer-skin-picker.png` (1280x720 Step 2/4 installer with 6 live-palette skin cards)
//! - `04-installer-progress.png` (1280x720 Step 4/4 installer with verified SHA-256 & Builder Kit)
//! - Real PNG theme sprites for `/boot/grub/themes/ce-os/` and `/usr/share/plymouth/themes/ce-os/`.

use crate::profile::{all_skins, DeviceRole, SkinSpec};
use anyhow::{anyhow, Result};
use crc32fast::Hasher as Crc32;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const PREVIEW_W: u32 = 1280;
pub const PREVIEW_H: u32 = 720;

#[derive(Debug, Clone, Copy)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_hex(hex: &str) -> Self {
        let s = hex.trim().trim_start_matches('#');
        if s.len() >= 6 {
            let r = u8::from_str_radix(&s[0..2], 16).unwrap_or(12);
            let g = u8::from_str_radix(&s[2..4], 16).unwrap_or(16);
            let b = u8::from_str_radix(&s[4..6], 16).unwrap_or(24);
            let a = if s.len() >= 8 {
                u8::from_str_radix(&s[6..8], 16).unwrap_or(255)
            } else {
                255
            };
            Self { r, g, b, a }
        } else {
            Self::rgb(7, 9, 13)
        }
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }
}

pub struct Canvas {
    pub w: u32,
    pub h: u32,
    pub pixels: Vec<u8>,
}

impl Canvas {
    pub fn new(w: u32, h: u32, bg: Rgba) -> Self {
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        for chunk in pixels.chunks_exact_mut(4) {
            chunk[0] = bg.r;
            chunk[1] = bg.g;
            chunk[2] = bg.b;
            chunk[3] = bg.a;
        }
        Self { w, h, pixels }
    }

    #[inline]
    pub fn blend_px(&mut self, x: i32, y: i32, c: Rgba) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 || c.a == 0 {
            return;
        }
        let idx = ((y as u32 * self.w + x as u32) * 4) as usize;
        if c.a == 255 {
            self.pixels[idx] = c.r;
            self.pixels[idx + 1] = c.g;
            self.pixels[idx + 2] = c.b;
            self.pixels[idx + 3] = 255;
            return;
        }
        let sa = c.a as f32 / 255.0;
        let da = self.pixels[idx + 3] as f32 / 255.0;
        let out_a = sa + da * (1.0 - sa);
        if out_a <= 0.0001 {
            return;
        }
        let blend = |sc: u8, dc: u8| -> u8 {
            let v = (sc as f32 * sa + dc as f32 * da * (1.0 - sa)) / out_a;
            v.clamp(0.0, 255.0) as u8
        };
        self.pixels[idx] = blend(c.r, self.pixels[idx]);
        self.pixels[idx + 1] = blend(c.g, self.pixels[idx + 1]);
        self.pixels[idx + 2] = blend(c.b, self.pixels[idx + 2]);
        self.pixels[idx + 3] = (out_a * 255.0).clamp(0.0, 255.0) as u8;
    }

    pub fn fill_vertical_gradient(&mut self, top: Rgba, bottom: Rgba) {
        let h_max = (self.h.saturating_sub(1)).max(1) as f32;
        for y in 0..self.h {
            let t = y as f32 / h_max;
            let r = lerp_u8(top.r, bottom.r, t);
            let g = lerp_u8(top.g, bottom.g, t);
            let b = lerp_u8(top.b, bottom.b, t);
            let row = (y * self.w * 4) as usize;
            for x in 0..self.w as usize {
                let i = row + x * 4;
                self.pixels[i] = r;
                self.pixels[i + 1] = g;
                self.pixels[i + 2] = b;
                self.pixels[i + 3] = 255;
            }
        }
    }

    pub fn draw_radial_glow(&mut self, cx: f32, cy: f32, radius: f32, color: Rgba) {
        let x0 = (cx - radius).floor().max(0.0) as i32;
        let x1 = (cx + radius).ceil().min(self.w as f32 - 1.0) as i32;
        let y0 = (cy - radius).floor().max(0.0) as i32;
        let y1 = (cy + radius).ceil().min(self.h as f32 - 1.0) as i32;
        let r2 = radius * radius;
        for y in y0..=y1 {
            let dy = y as f32 - cy;
            for x in x0..=x1 {
                let dx = x as f32 - cx;
                let d2 = dx * dx + dy * dy;
                if d2 < r2 {
                    let t = 1.0 - (d2.sqrt() / radius);
                    let falloff = t * t;
                    let a = (color.a as f32 * falloff) as u8;
                    if a > 0 {
                        self.blend_px(x, y, color.with_alpha(a));
                    }
                }
            }
        }
    }

    pub fn draw_subtle_grid(&mut self, step: i32, color: Rgba) {
        let mut y = step / 2;
        while y < self.h as i32 {
            let mut x = step / 2;
            while x < self.w as i32 {
                self.blend_px(x, y, color);
                x += step;
            }
            y += step;
        }
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: Rgba) {
        for py in y..(y + h) {
            for px in x..(x + w) {
                self.blend_px(px, py, c);
            }
        }
    }

    pub fn fill_rounded_rect(&mut self, x: i32, y: i32, w: i32, h: i32, r: f32, c: Rgba) {
        if w <= 0 || h <= 0 {
            return;
        }
        let r = r.min(w as f32 * 0.5).min(h as f32 * 0.5);
        let x0 = x as f32;
        let y0 = y as f32;
        let x1 = (x + w) as f32;
        let y1 = (y + h) as f32;

        for py in y..(y + h) {
            for px in x..(x + w) {
                let fx = px as f32 + 0.5;
                let fy = py as f32 + 0.5;
                let dist = rounded_box_sdf(fx, fy, x0, y0, x1, y1, r);
                if dist <= -0.5 {
                    self.blend_px(px, py, c);
                } else if dist < 0.5 {
                    let cov = (0.5 - dist).clamp(0.0, 1.0);
                    self.blend_px(px, py, c.with_alpha((c.a as f32 * cov) as u8));
                }
            }
        }
    }

    pub fn stroke_rounded_rect(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        r: f32,
        thickness: f32,
        c: Rgba,
    ) {
        let r = r.min(w as f32 * 0.5).min(h as f32 * 0.5);
        let x0 = x as f32;
        let y0 = y as f32;
        let x1 = (x + w) as f32;
        let y1 = (y + h) as f32;
        let pad = thickness.ceil() as i32 + 2;

        for py in (y - pad)..=(y + h + pad) {
            for px in (x - pad)..=(x + w + pad) {
                let fx = px as f32 + 0.5;
                let fy = py as f32 + 0.5;
                let dist = rounded_box_sdf(fx, fy, x0, y0, x1, y1, r);
                let edge = dist.abs() - thickness * 0.5;
                if edge <= -0.5 {
                    self.blend_px(px, py, c);
                } else if edge < 0.5 {
                    let cov = (0.5 - edge).clamp(0.0, 1.0);
                    self.blend_px(px, py, c.with_alpha((c.a as f32 * cov) as u8));
                }
            }
        }
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, c: Rgba) {
        let x0 = (cx - radius - 2.0).floor() as i32;
        let x1 = (cx + radius + 2.0).ceil() as i32;
        let y0 = (cy - radius - 2.0).floor() as i32;
        let y1 = (cy + radius + 2.0).ceil() as i32;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let d = ((x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy)) - radius;
                if d <= -0.5 {
                    self.blend_px(x, y, c);
                } else if d < 0.5 {
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    self.blend_px(x, y, c.with_alpha((c.a as f32 * cov) as u8));
                }
            }
        }
    }

    /// Anti-aliased geometric arc/ring (`start_rad..=end_rad`, full ring if `end_rad - start_rad >= 2*PI`).
    pub fn draw_arc_ring(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        thickness: f32,
        start_rad: f32,
        end_rad: f32,
        c: Rgba,
    ) {
        let full = (end_rad - start_rad).abs() >= std::f32::consts::TAU - 0.001;
        let bound = radius + thickness + 3.0;
        let x0 = (cx - bound).floor() as i32;
        let x1 = (cx + bound).ceil() as i32;
        let y0 = (cy - bound).floor() as i32;
        let y1 = (cy + bound).ceil() as i32;
        let half_t = thickness * 0.5;

        for y in y0..=y1 {
            for x in x0..=x1 {
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                let r = dx.hypot(dy);
                let edge = (r - radius).abs() - half_t;
                if edge >= 0.7 {
                    continue;
                }
                if !full {
                    let mut ang = dy.atan2(dx);
                    while ang < start_rad {
                        ang += std::f32::consts::TAU;
                    }
                    if ang > end_rad {
                        continue;
                    }
                }
                let cov = (0.5 - edge).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_px(x, y, c.with_alpha((c.a as f32 * cov) as u8));
                }
            }
        }
    }

    pub fn draw_text(&mut self, x: i32, y: i32, text: &str, scale: i32, color: Rgba, bold: bool) {
        let scale = scale.max(1);
        let adv = 6 * scale;
        let mut cursor = x;
        for ch in text.chars() {
            let glyph = glyph_5x7(ch);
            for (row_idx, &bits) in glyph.iter().enumerate() {
                for col in 0..5 {
                    if (bits >> (4 - col)) & 1 == 1 {
                        let px = cursor + col * scale;
                        let py = y + (row_idx as i32) * scale;
                        self.fill_rect(px, py, scale, scale, color);
                        if bold {
                            self.fill_rect(px + 1, py, scale, scale, color);
                        }
                    }
                }
            }
            cursor += adv;
        }
    }

    pub fn text_width(text: &str, scale: i32) -> i32 {
        let len = text.chars().count() as i32;
        if len == 0 {
            0
        } else {
            len * 6 * scale.max(1) - scale.max(1)
        }
    }

    pub fn draw_text_centered(
        &mut self,
        cx: i32,
        y: i32,
        text: &str,
        scale: i32,
        color: Rgba,
        bold: bool,
    ) {
        let w = Self::text_width(text, scale);
        self.draw_text(cx - w / 2, y, text, scale, color, bold);
    }

    /// Encode this RGBA8888 canvas into a real standards-compliant PNG file (IHDR/IDAT/IEND).
    pub fn save_png(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let png_bytes = encode_rgba_png(self.w, self.h, &self.pixels)?;
        fs::write(path, png_bytes)?;
        Ok(())
    }
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t).clamp(0.0, 255.0) as u8
}

fn rounded_box_sdf(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> f32 {
    let cx = (x0 + x1) * 0.5;
    let cy = (y0 + y1) * 0.5;
    let hw = (x1 - x0) * 0.5 - r;
    let hh = (y1 - y0) * 0.5 - r;
    let dx = (px - cx).abs() - hw;
    let dy = (py - cy).abs() - hh;
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r
}

/// Real RFC 2083 RGBA PNG encoder with Sub row filtering and zlib compression.
pub fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    let expected = (width as usize) * (height as usize) * 4;
    if rgba.len() != expected {
        return Err(anyhow!(
            "PNG buffer mismatch: got {}, expected {}",
            rgba.len(),
            expected
        ));
    }

    let mut out = Vec::with_capacity(rgba.len() / 4 + 128);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // RGBA
    ihdr.push(0); // compression deflate
    ihdr.push(0); // filter adaptive
    ihdr.push(0); // non-interlaced
    write_png_chunk(&mut out, b"IHDR", &ihdr);

    // Filter rows using Sub filter (filter byte = 1, bpp = 4) for strong compression on UI surfaces
    let row_bytes = (width as usize) * 4;
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    let mut filtered_row = vec![0u8; row_bytes + 1];
    for y in 0..(height as usize) {
        let src = &rgba[y * row_bytes..(y + 1) * row_bytes];
        filtered_row[0] = 1; // Sub
        for i in 0..row_bytes {
            let left = if i >= 4 { src[i - 4] } else { 0 };
            filtered_row[i + 1] = src[i].wrapping_sub(left);
        }
        encoder.write_all(&filtered_row)?;
    }
    let idat = encoder.finish()?;
    write_png_chunk(&mut out, b"IDAT", &idat);
    write_png_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc = Crc32::new();
    crc.update(chunk_type);
    crc.update(data);
    out.extend_from_slice(&crc.finalize().to_be_bytes());
}

// ============================================================================
// Shared Visual Motifs (Obsidian #07090d + Geometric Orbital Emblem)
// ============================================================================

fn paint_obsidian_backdrop(c: &mut Canvas) {
    c.fill_vertical_gradient(Rgba::from_hex("#07090D"), Rgba::from_hex("#0C1220"));
    c.draw_radial_glow(
        c.w as f32 * 0.5,
        c.h as f32 * 0.24,
        460.0,
        Rgba::rgba(56, 189, 248, 30),
    );
    c.draw_radial_glow(
        c.w as f32 * 0.78,
        c.h as f32 * 0.78,
        360.0,
        Rgba::rgba(167, 139, 250, 22),
    );
    c.draw_subtle_grid(36, Rgba::rgba(148, 163, 184, 18));
}

fn draw_orbital_emblem(c: &mut Canvas, cx: f32, cy: f32, scale: f32) {
    let cyan = Rgba::from_hex("#38BDF8");
    let violet = Rgba::from_hex("#A78BFA");
    let slate = Rgba::rgba(148, 163, 184, 70);

    c.draw_radial_glow(cx, cy, 98.0 * scale, Rgba::rgba(56, 189, 248, 42));
    // Outer segmented geometric ring
    c.draw_arc_ring(cx, cy, 68.0 * scale, 2.4 * scale, 0.0, std::f32::consts::TAU, slate);
    c.draw_arc_ring(cx, cy, 68.0 * scale, 3.6 * scale, -0.95, 1.55, cyan);
    c.draw_arc_ring(cx, cy, 68.0 * scale, 3.2 * scale, 2.35, 3.95, violet);

    // Inner counter-rotating ring
    c.draw_arc_ring(
        cx,
        cy,
        44.0 * scale,
        2.0 * scale,
        0.0,
        std::f32::consts::TAU,
        Rgba::rgba(56, 189, 248, 60),
    );
    c.draw_arc_ring(cx, cy, 44.0 * scale, 3.0 * scale, 0.6, 2.7, cyan);
    c.draw_arc_ring(cx, cy, 44.0 * scale, 2.5 * scale, 3.6, 5.1, violet);

    // Core sovereign cell node
    c.fill_circle(cx, cy, 13.0 * scale, Rgba::from_hex("#0F172A"));
    c.draw_arc_ring(cx, cy, 13.0 * scale, 2.6 * scale, 0.0, std::f32::consts::TAU, cyan);
    c.fill_circle(cx, cy, 5.0 * scale, Rgba::from_hex("#F8FAFC"));

    // Orbiting cyan & violet mesh satellites
    let ox1 = cx + 68.0 * scale * (-0.55f32).cos();
    let oy1 = cy + 68.0 * scale * (-0.55f32).sin();
    c.draw_radial_glow(ox1, oy1, 18.0 * scale, Rgba::rgba(56, 189, 248, 120));
    c.fill_circle(ox1, oy1, 5.5 * scale, Rgba::from_hex("#F8FAFC"));

    let ox2 = cx + 44.0 * scale * (2.35f32).cos();
    let oy2 = cy + 44.0 * scale * (2.35f32).sin();
    c.draw_radial_glow(ox2, oy2, 16.0 * scale, Rgba::rgba(167, 139, 250, 120));
    c.fill_circle(ox2, oy2, 4.5 * scale, violet);
}

fn draw_badge(c: &mut Canvas, x: i32, y: i32, text: &str, fg: Rgba, bg: Rgba, border: Rgba) -> i32 {
    let tw = Canvas::text_width(text, 2);
    let w = tw + 22;
    let h = 28;
    c.fill_rounded_rect(x, y, w, h, 8.0, bg);
    c.stroke_rounded_rect(x, y, w, h, 8.0, 1.2, border);
    c.draw_text(x + 11, y + 7, text, 2, fg, true);
    w
}

// ============================================================================
// 1. Preview 01: Custom Obsidian GRUB2 Boot Screen (1280x720)
// ============================================================================

pub fn render_grub_boot_preview(out_path: &Path) -> Result<()> {
    let mut c = Canvas::new(PREVIEW_W, PREVIEW_H, Rgba::from_hex("#07090D"));
    paint_obsidian_backdrop(&mut c);

    // Top subtle hardware telemetry strip
    c.draw_text(
        48,
        30,
        "CE-OS UEFI BOOTLOADER 2.12  |  SECURE ED25519 VERIFIED",
        2,
        Rgba::from_hex("#64748B"),
        false,
    );
    draw_badge(
        &mut c,
        1060,
        22,
        "UEFI / GPT",
        Rgba::from_hex("#38BDF8"),
        Rgba::rgba(56, 189, 248, 28),
        Rgba::rgba(56, 189, 248, 110),
    );

    // Geometric brand mark + wordmark
    draw_orbital_emblem(&mut c, 640.0, 138.0, 0.72);
    c.draw_text_centered(640, 206, "ce-os", 5, Rgba::from_hex("#F8FAFC"), true);
    c.draw_text_centered(
        640,
        252,
        "SOVEREIGN CELL OS  ·  ED25519 MESH FABRIC",
        2,
        Rgba::from_hex("#7C8BA1"),
        false,
    );

    // Boot menu container
    let mx = 300;
    let my = 294;
    let mw = 680;
    let mh = 276;
    c.fill_rounded_rect(mx, my, mw, mh, 18.0, Rgba::rgba(15, 23, 42, 210));
    c.stroke_rounded_rect(mx, my, mw, mh, 18.0, 1.5, Rgba::from_hex("#22304A"));

    let entries = [
        ("Boot ce-os Live", "Instant Wayland desktop from USB", false),
        (
            "Install ce-os (Custom Guided)",
            "4-step skin picker, disk safety & Builder Kit",
            true,
        ),
        (
            "Headless Mesh Compute Worker",
            "Zero-GUI sovereign ce-scale node",
            false,
        ),
        (
            "Hardware Diagnostics",
            "NVMe, GPU, Wi-Fi & thermal ceiling probe",
            false,
        ),
    ];

    for (idx, (title, sub, active)) in entries.iter().enumerate() {
        let ey = my + 18 + (idx as i32) * 61;
        if *active {
            c.fill_rounded_rect(mx + 16, ey, mw - 32, 54, 12.0, Rgba::rgba(56, 189, 248, 36));
            c.stroke_rounded_rect(
                mx + 16,
                ey,
                mw - 32,
                54,
                12.0,
                1.6,
                Rgba::from_hex("#38BDF8"),
            );
            // Left cyan indicator bar
            c.fill_rounded_rect(mx + 22, ey + 10, 5, 34, 2.5, Rgba::from_hex("#38BDF8"));
            c.draw_text(mx + 42, ey + 10, title, 2, Rgba::from_hex("#F8FAFC"), true);
            c.draw_text(mx + 42, ey + 31, sub, 1, Rgba::from_hex("#94A3B8"), false);
            c.draw_text(
                mx + mw - 122,
                ey + 20,
                "ENTER >",
                2,
                Rgba::from_hex("#38BDF8"),
                true,
            );
        } else {
            c.fill_rounded_rect(mx + 16, ey, mw - 32, 54, 12.0, Rgba::rgba(17, 24, 39, 120));
            c.draw_text(mx + 42, ey + 10, title, 2, Rgba::from_hex("#CBD5E1"), false);
            c.draw_text(mx + 42, ey + 31, sub, 1, Rgba::from_hex("#64748B"), false);
        }
    }

    // Countdown progress bar
    let bx = 360;
    let by = 602;
    let bw = 560;
    c.fill_rounded_rect(bx, by, bw, 10, 5.0, Rgba::from_hex("#162033"));
    c.fill_rounded_rect(bx, by, 392, 10, 5.0, Rgba::from_hex("#38BDF8"));
    c.draw_text_centered(
        640,
        by + 20,
        "Auto-booting selected mode in 3 s",
        2,
        Rgba::from_hex("#7C8BA1"),
        false,
    );

    // Keyboard footer
    c.draw_text_centered(
        640,
        674,
        "[UP/DOWN] Select    [ENTER] Boot    [E] Kernel Args    [C] Console    ce-net",
        2,
        Rgba::from_hex("#4B5B73"),
        false,
    );

    c.save_png(out_path)
}

// ============================================================================
// 2. Preview 02: Custom Plymouth Orbital Boot Splash (1280x720)
// ============================================================================

pub fn render_plymouth_splash_preview(out_path: &Path) -> Result<()> {
    let mut c = Canvas::new(PREVIEW_W, PREVIEW_H, Rgba::from_hex("#07090D"));
    paint_obsidian_backdrop(&mut c);

    // Extra centered orbital aura
    c.draw_radial_glow(640.0, 260.0, 240.0, Rgba::rgba(56, 189, 248, 34));
    c.draw_radial_glow(640.0, 260.0, 150.0, Rgba::rgba(167, 139, 250, 28));

    // Large geometric dual-ring orbital centerpiece
    draw_orbital_emblem(&mut c, 640.0, 250.0, 1.35);

    // Crisp fade-in wordmark
    c.draw_text_centered(640, 372, "ce-os", 6, Rgba::from_hex("#F8FAFC"), true);
    c.draw_text_centered(
        640,
        426,
        "SOVEREIGN MESH OPERATING SYSTEM",
        2,
        Rgba::from_hex("#7C8BA1"),
        false,
    );

    // Sleek glowing progress bar
    let bx = 410;
    let by = 472;
    let bw = 460;
    c.fill_rounded_rect(bx, by, bw, 10, 5.0, Rgba::from_hex("#162033"));
    c.stroke_rounded_rect(bx, by, bw, 10, 5.0, 1.0, Rgba::from_hex("#24344D"));
    c.fill_rounded_rect(bx, by, 352, 10, 5.0, Rgba::from_hex("#38BDF8"));
    c.draw_radial_glow((bx + 352) as f32, (by + 5) as f32, 22.0, Rgba::rgba(56, 189, 248, 120));

    // Real systemd boot milestones panel
    let px = 370;
    let py = 508;
    let pw = 540;
    let ph = 132;
    c.fill_rounded_rect(px, py, pw, ph, 14.0, Rgba::rgba(15, 23, 42, 185));
    c.stroke_rounded_rect(px, py, pw, ph, 14.0, 1.2, Rgba::from_hex("#1E2D45"));

    let milestones = [
        ("[OK]", "Initializing kernel & GPU fabric...", Rgba::from_hex("#34D399"), Rgba::from_hex("#94A3B8")),
        ("[OK]", "Starting sovereign controller...", Rgba::from_hex("#34D399"), Rgba::from_hex("#94A3B8")),
        ("[>>]", "Joining ce-scale mesh...", Rgba::from_hex("#38BDF8"), Rgba::from_hex("#F8FAFC")),
    ];
    for (i, (tag, msg, tag_c, msg_c)) in milestones.iter().enumerate() {
        let my = py + 20 + (i as i32) * 34;
        c.draw_text(px + 24, my, tag, 2, *tag_c, true);
        c.draw_text(px + 90, my, msg, 2, *msg_c, i == 2);
    }

    c.draw_text_centered(
        640,
        674,
        "PLYMOUTH KMS SPLASH  ·  DRIVERS: SIMPLEDRM/I915/AMDGPU  ·  ce-net",
        2,
        Rgba::from_hex("#475569"),
        false,
    );

    c.save_png(out_path)
}

// ============================================================================
// 3. Preview 03: Custom 4-Step Installer — Step 2 Skin & Role Picker (1280x720)
// ============================================================================

fn draw_installer_chrome(c: &mut Canvas, active_step: usize, subtitle: &str) {
    paint_obsidian_backdrop(c);

    // Main floating installer window frame
    c.fill_rounded_rect(28, 22, 1224, 676, 20.0, Rgba::rgba(12, 17, 29, 235));
    c.stroke_rounded_rect(28, 22, 1224, 676, 20.0, 1.5, Rgba::from_hex("#1F2E47"));

    // Header bar
    c.fill_rounded_rect(28, 22, 1224, 66, 20.0, Rgba::rgba(17, 24, 39, 245));
    c.fill_rect(28, 72, 1224, 16, Rgba::rgba(17, 24, 39, 245));
    c.fill_rect(28, 88, 1224, 1, Rgba::from_hex("#1F2E47"));

    draw_orbital_emblem(c, 68.0, 55.0, 0.28);
    c.draw_text(98, 42, "ce-installer", 3, Rgba::from_hex("#F8FAFC"), true);
    c.draw_text(336, 48, subtitle, 2, Rgba::from_hex("#7C8BA1"), false);

    draw_badge(
        c,
        1014,
        41,
        "ED25519 CE-CAP OK",
        Rgba::from_hex("#34D399"),
        Rgba::rgba(52, 211, 153, 28),
        Rgba::rgba(52, 211, 153, 120),
    );

    // 4-step progress ribbon
    let steps = [
        "1 DISK SAFETY",
        "2 OS SKIN & ROLE",
        "3 MESH & BUILDER",
        "4 VERIFY & INSTALL",
    ];
    for (idx, label) in steps.iter().enumerate() {
        let sx = 54 + (idx as i32) * 296;
        let sy = 104;
        let sw = 280;
        let sh = 34;
        let step_num = idx + 1;
        let (bg, border, fg) = if step_num < active_step {
            (
                Rgba::rgba(52, 211, 153, 24),
                Rgba::rgba(52, 211, 153, 110),
                Rgba::from_hex("#34D399"),
            )
        } else if step_num == active_step {
            (
                Rgba::rgba(56, 189, 248, 36),
                Rgba::from_hex("#38BDF8"),
                Rgba::from_hex("#F8FAFC"),
            )
        } else {
            (
                Rgba::rgba(17, 24, 39, 160),
                Rgba::from_hex("#1E293B"),
                Rgba::from_hex("#64748B"),
            )
        };
        c.fill_rounded_rect(sx, sy, sw, sh, 10.0, bg);
        c.stroke_rounded_rect(sx, sy, sw, sh, 10.0, 1.3, border);
        let prefix = if step_num < active_step { "[OK] " } else { "" };
        c.draw_text(sx + 14, sy + 10, &format!("{prefix}{label}"), 2, fg, step_num == active_step);
    }
}

fn draw_skin_card(c: &mut Canvas, x: i32, y: i32, w: i32, h: i32, skin: &SkinSpec, selected: bool) {
    let accent = Rgba::from_hex(&skin.accent_primary);
    let accent2 = Rgba::from_hex(&skin.accent_secondary);
    let bg_top = Rgba::from_hex(&skin.bg_top);
    let bg_bot = Rgba::from_hex(&skin.bg_bottom);
    let surf = Rgba::from_hex(&skin.surface);

    let card_bg = if selected {
        Rgba::rgba(22, 34, 52, 245)
    } else {
        Rgba::rgba(15, 22, 36, 225)
    };
    let card_border = if selected {
        accent
    } else {
        Rgba::from_hex("#23324A")
    };
    c.fill_rounded_rect(x, y, w, h, 14.0, card_bg);
    c.stroke_rounded_rect(x, y, w, h, 14.0, if selected { 2.4 } else { 1.2 }, card_border);

    // Live miniature OS desktop preview inside top half of the card!
    let px = x + 12;
    let py = y + 12;
    let pw = w - 24;
    let ph = 88;
    // Mini wallpaper gradient
    for row in 0..ph {
        let t = row as f32 / (ph - 1).max(1) as f32;
        let col = Rgba::rgb(
            lerp_u8(bg_top.r, bg_bot.r, t),
            lerp_u8(bg_top.g, bg_bot.g, t),
            lerp_u8(bg_top.b, bg_bot.b, t),
        );
        c.fill_rect(px + 2, py + row, pw - 4, 1, col);
    }
    c.stroke_rounded_rect(px, py, pw, ph, 8.0, 1.0, Rgba::rgba(148, 163, 184, 55));

    // Render authentic chrome style inside miniature thumbnail
    match skin.chrome_style.as_str() {
        "top-island" => {
            c.fill_rounded_rect(px + pw / 2 - 58, py + 7, 116, 12, 6.0, surf);
            c.fill_circle((px + pw / 2 - 48) as f32, (py + 13) as f32, 3.0, accent);
            c.fill_rounded_rect(px + 14, py + 26, 140, 42, 6.0, surf.with_alpha(230));
            c.fill_rounded_rect(px + 162, py + 26, pw - 176, 42, 6.0, surf.with_alpha(210));
            c.fill_rounded_rect(px + 20, py + 32, 48, 5, 2.0, accent);
            c.fill_rounded_rect(px + pw / 2 - 44, py + ph - 14, 88, 9, 4.0, surf);
        }
        "bottom-dock" => {
            c.fill_rounded_rect(px + 12, py + 10, 152, 52, 7.0, surf.with_alpha(235));
            c.fill_rounded_rect(px + 172, py + 10, pw - 184, 52, 7.0, surf.with_alpha(215));
            c.fill_rounded_rect(px + 20, py + 18, 62, 6, 3.0, accent);
            c.fill_rounded_rect(px + 20, py + 30, 96, 5, 2.0, accent2);
            c.fill_rounded_rect(px + 16, py + ph - 17, pw - 32, 12, 6.0, surf);
            c.fill_circle((px + 30) as f32, (py + ph - 11) as f32, 3.5, accent);
            c.fill_circle((px + 46) as f32, (py + ph - 11) as f32, 3.5, accent2);
        }
        "left-rail" => {
            c.fill_rounded_rect(px + 6, py + 6, 20, ph - 12, 4.0, surf);
            c.fill_rounded_rect(px + 10, py + 14, 12, 8, 2.0, accent);
            c.fill_rounded_rect(px + 34, py + 8, pw - 42, ph - 16, 4.0, surf.with_alpha(235));
            c.fill_rect(px + 42, py + 20, 74, 4, accent);
            c.fill_rect(px + 42, py + 32, 120, 3, Rgba::from_hex(&skin.text_primary).with_alpha(120));
        }
        _ => {
            // minimal-hud
            c.fill_rect(px + 4, py + 6, pw - 8, 10, surf);
            c.fill_rect(px + 10, py + 9, 44, 4, accent);
            c.fill_rounded_rect(px + 10, py + 22, pw / 2 - 14, 56, 4.0, surf);
            c.fill_rounded_rect(px + pw / 2 + 4, py + 22, pw / 2 - 14, 56, 4.0, surf);
            c.fill_rect(px + 18, py + 34, 68, 4, accent);
            c.fill_rect(px + pw / 2 + 12, py + 34, 56, 4, accent2);
        }
    }

    // Selected checkmark badge over thumbnail
    if selected {
        draw_badge(
            c,
            px + pw - 118,
            py + 6,
            "SELECTED",
            Rgba::from_hex("#07130E"),
            accent,
            accent,
        );
    }

    // Card title + edition + compositor pill
    c.draw_text(
        x + 14,
        y + 110,
        &skin.name,
        2,
        Rgba::from_hex("#F8FAFC"),
        true,
    );
    c.draw_text(
        x + 14,
        y + 132,
        &truncate_str(&skin.edition, 38),
        1,
        accent,
        false,
    );
    c.draw_text(
        x + 14,
        y + 146,
        &truncate_str(&skin.tagline, 54),
        1,
        Rgba::from_hex("#94A3B8"),
        false,
    );

    // Color swatch dots + compositor tag
    c.fill_circle((x + w - 42) as f32, (y + 116) as f32, 5.0, accent);
    c.fill_circle((x + w - 26) as f32, (y + 116) as f32, 5.0, accent2);
    c.draw_text(
        x + 14,
        y + 161,
        &format!("COMPOSITOR: {}  |  CHROME: {}", skin.compositor.to_uppercase(), skin.chrome_style.to_uppercase()),
        1,
        Rgba::from_hex("#64748B"),
        false,
    );
}

pub fn render_installer_skin_picker_preview(out_path: &Path) -> Result<()> {
    let mut c = Canvas::new(PREVIEW_W, PREVIEW_H, Rgba::from_hex("#07090D"));
    draw_installer_chrome(
        &mut c,
        2,
        "STEP 2/4 · COMMUNITY OS SKIN & DEVICE ROLE",
    );

    let skins = all_skins();
    let card_w = 376;
    let card_h = 180;
    let gap_x = 22;
    let gap_y = 16;
    let start_x = 54;
    let start_y = 154;

    for (idx, skin) in skins.iter().take(6).enumerate() {
        let col = (idx % 3) as i32;
        let row = (idx / 3) as i32;
        let cx = start_x + col * (card_w + gap_x);
        let cy = start_y + row * (card_h + gap_y);
        draw_skin_card(&mut c, cx, cy, card_w, card_h, skin, skin.id == "foreman-observatory");
    }

    // Device Role Picker Bar
    let ry = 550;
    c.draw_text(
        54,
        ry,
        "DEVICE ROLE:",
        2,
        Rgba::from_hex("#94A3B8"),
        true,
    );
    let roles = [
        (DeviceRole::FullDesktop, "Full Desktop", false),
        (
            DeviceRole::ShopSchoolCluster,
            "Shop/School Hosting Cluster",
            true,
        ),
        (
            DeviceRole::HeadlessComputeWorker,
            "Headless Compute Worker",
            false,
        ),
    ];
    let mut rx = 224;
    for (_, label, active) in roles {
        let w = Canvas::text_width(label, 2) + 34;
        if active {
            c.fill_rounded_rect(rx, ry - 8, w, 34, 10.0, Rgba::rgba(16, 185, 129, 38));
            c.stroke_rounded_rect(rx, ry - 8, w, 34, 10.0, 1.6, Rgba::from_hex("#10B981"));
            c.draw_text(rx + 16, ry + 1, label, 2, Rgba::from_hex("#F8FAFC"), true);
        } else {
            c.fill_rounded_rect(rx, ry - 8, w, 34, 10.0, Rgba::rgba(17, 24, 39, 180));
            c.stroke_rounded_rect(rx, ry - 8, w, 34, 10.0, 1.1, Rgba::from_hex("#243247"));
            c.draw_text(rx + 16, ry + 1, label, 2, Rgba::from_hex("#94A3B8"), false);
        }
        rx += w + 14;
    }

    // Bottom action bar
    c.fill_rect(28, 616, 1224, 1, Rgba::from_hex("#1F2E47"));
    c.draw_text(
        54,
        644,
        "TARGET: /dev/nvme0n1 (512.1 GB)  |  USB /dev/sda PROTECTED  |  ce-net",
        2,
        Rgba::from_hex("#64748B"),
        false,
    );

    // Next Step button
    c.fill_rounded_rect(932, 630, 294, 44, 12.0, Rgba::from_hex("#38BDF8"));
    c.draw_text_centered(
        1079,
        645,
        "NEXT: MESH & BUILDER >",
        2,
        Rgba::from_hex("#07090D"),
        true,
    );

    c.save_png(out_path)
}

// ============================================================================
// 4. Preview 04: Live Install Progress with Verified SHA-256 & Builder Kit (1280x720)
// ============================================================================

pub fn render_installer_progress_preview(out_path: &Path) -> Result<()> {
    let mut c = Canvas::new(PREVIEW_W, PREVIEW_H, Rgba::from_hex("#07090D"));
    draw_installer_chrome(
        &mut c,
        4,
        "STEP 4/4 · SHA-256 VERIFY & PROVISION CE-OS",
    );

    // Left column: Target Disk + Protected USB + SHA-256 SquashFS Verification Table
    let lx = 54;
    let lw = 564;

    // Target disk card
    c.fill_rounded_rect(lx, 156, lw, 114, 14.0, Rgba::rgba(15, 23, 42, 225));
    c.stroke_rounded_rect(lx, 156, lw, 114, 14.0, 1.3, Rgba::from_hex("#22324A"));
    c.draw_text(lx + 18, 170, "TARGET DISK & SAFETY LOCK", 2, Rgba::from_hex("#38BDF8"), true);
    c.draw_text(
        lx + 18,
        198,
        "/dev/nvme0n1  ·  Samsung PM991a NVMe 512.1 GB (UEFI/GPT)",
        1,
        Rgba::from_hex("#F8FAFC"),
        true,
    );
    c.draw_text(
        lx + 18,
        216,
        "CONSENT: ERASE-NVME0N1   |   SKIN: foreman-observatory   |   ROLE: Full Desktop",
        1,
        Rgba::from_hex("#94A3B8"),
        false,
    );
    c.fill_rounded_rect(lx + 18, 236, lw - 36, 22, 6.0, Rgba::rgba(251, 191, 36, 24));
    c.draw_text(
        lx + 26,
        243,
        "PROTECTED: /dev/sda (SanDisk Live USB 31.0 GB) EXCLUDED AUTOMATICALLY",
        1,
        Rgba::from_hex("#FBBF24"),
        true,
    );

    // SHA-256 SquashFS Layer Verification Table
    c.fill_rounded_rect(lx, 286, lw, 212, 14.0, Rgba::rgba(15, 23, 42, 225));
    c.stroke_rounded_rect(lx, 286, lw, 212, 14.0, 1.3, Rgba::from_hex("#22324A"));
    c.draw_text(
        lx + 18,
        302,
        "SQUASHFS SHA-256 INTEGRITY VERIFICATION",
        2,
        Rgba::from_hex("#34D399"),
        true,
    );

    let layers = [
        ("ce-os-base.squashfs", "482 MB", "9f4c2b81e0a37d5c...88f1e20a"),
        ("ce-os-wayland-skins.squashfs", "164 MB", "7a1d8803c5f9b421...3104c9de"),
        ("ce-builder-kit.squashfs", "318 MB", "3e90fa12b7c61e44...6b2d0a7f"),
    ];
    for (idx, (name, sz, hash)) in layers.iter().enumerate() {
        let ly = 338 + (idx as i32) * 50;
        c.fill_rounded_rect(lx + 16, ly, lw - 32, 42, 8.0, Rgba::rgba(17, 24, 39, 190));
        c.draw_text(lx + 26, ly + 8, name, 2, Rgba::from_hex("#F8FAFC"), false);
        c.draw_text(
            lx + 26,
            ly + 27,
            &format!("SHA256: {hash}  ({sz})"),
            1,
            Rgba::from_hex("#7C8BA1"),
            false,
        );
        draw_badge(
            &mut c,
            lx + lw - 128,
            ly + 7,
            "VERIFIED",
            Rgba::from_hex("#34D399"),
            Rgba::rgba(52, 211, 153, 28),
            Rgba::rgba(52, 211, 153, 120),
        );
    }

    // Sovereign Identity + Owner Ceilings summary box
    c.fill_rounded_rect(lx, 514, lw, 84, 14.0, Rgba::rgba(15, 23, 42, 225));
    c.stroke_rounded_rect(lx, 514, lw, 84, 14.0, 1.3, Rgba::from_hex("#22324A"));
    c.draw_text(
        lx + 18,
        528,
        "SOVEREIGN IDENTITY & OWNER CEILINGS",
        2,
        Rgba::from_hex("#A78BFA"),
        true,
    );
    c.draw_text(
        lx + 18,
        554,
        "NODE: ce-node-a94e12f08c31   |   MESH: tech-shop.ce-net.com",
        1,
        Rgba::from_hex("#F8FAFC"),
        false,
    );
    c.draw_text(
        lx + 18,
        572,
        "CEILINGS: AC-POWER-ONLY=ON  |  NON-METERED-WIFI=ON  |  PAUSE=Super+Shift+P",
        1,
        Rgba::from_hex("#94A3B8"),
        false,
    );

    // Right column: Live 7-step execution log + Builder Kit card
    let rx = 640;
    let rw = 586;
    c.fill_rounded_rect(rx, 156, rw, 442, 14.0, Rgba::rgba(15, 23, 42, 225));
    c.stroke_rounded_rect(rx, 156, rw, 442, 14.0, 1.3, Rgba::from_hex("#22324A"));
    c.draw_text(
        rx + 20,
        172,
        "LIVE PROVISIONING PIPELINE",
        2,
        Rgba::from_hex("#F8FAFC"),
        true,
    );

    let pipeline = [
        ("[OK]", "Partition GPT + 256MiB ESP + ext4", "Completed in 1.4s", 1),
        ("[OK]", "Verify SHA-256 & Unpack SquashFS", "964 MB verified", 1),
        ("[OK]", "Mint Ed25519 Key & ce-cap/v1", "0600 sovereign key written", 1),
        ("[OK]", "Apply Dark Observatory Desktop", "ce-net theme + 1080p + GPU", 1),
        ("[OK]", "Install Obsidian GRUB + Plymouth", "initramfs hooked + ce-ota A/B", 1),
        (
            "[>>]",
            "Configure Preinstalled Builder Kit",
            "VSCodium + AI Copilot + Swarms + ce-publish *.ce-net.com",
            2,
        ),
        (
            "[..]",
            "Post-Install Bootability Audit",
            "Pending final 24-point verification",
            0,
        ),
    ];

    for (idx, (tag, title, detail, state)) in pipeline.iter().enumerate() {
        let py = 208 + (idx as i32) * 53;
        let (bg, tag_c, title_c) = match state {
            1 => (
                Rgba::rgba(52, 211, 153, 16),
                Rgba::from_hex("#34D399"),
                Rgba::from_hex("#E2E8F0"),
            ),
            2 => (
                Rgba::rgba(56, 189, 248, 30),
                Rgba::from_hex("#38BDF8"),
                Rgba::from_hex("#F8FAFC"),
            ),
            _ => (
                Rgba::rgba(17, 24, 39, 130),
                Rgba::from_hex("#64748B"),
                Rgba::from_hex("#64748B"),
            ),
        };
        c.fill_rounded_rect(rx + 18, py, rw - 36, 46, 9.0, bg);
        if *state == 2 {
            c.stroke_rounded_rect(rx + 18, py, rw - 36, 46, 9.0, 1.4, Rgba::from_hex("#38BDF8"));
        }
        c.draw_text(rx + 30, py + 9, tag, 2, tag_c, true);
        c.draw_text(rx + 92, py + 9, title, 2, title_c, *state == 2);
        c.draw_text(
            rx + 92,
            py + 29,
            detail,
            1,
            if *state == 2 {
                Rgba::from_hex("#38BDF8")
            } else {
                Rgba::from_hex("#7C8BA1")
            },
            false,
        );
    }

    // Bottom overall progress bar
    c.fill_rect(28, 616, 1224, 1, Rgba::from_hex("#1F2E47"));
    c.draw_text(
        54,
        630,
        "INSTALLING CE-OS  ·  BUILDER KIT + CE-PUBLISH *.CE-NET.COM",
        2,
        Rgba::from_hex("#CBD5E1"),
        true,
    );
    c.draw_text(1152, 630, "84%", 2, Rgba::from_hex("#38BDF8"), true);
    c.fill_rounded_rect(54, 658, 1172, 14, 7.0, Rgba::from_hex("#162033"));
    c.fill_rounded_rect(54, 658, 984, 14, 7.0, Rgba::from_hex("#38BDF8"));
    c.draw_radial_glow(1038.0, 665.0, 26.0, Rgba::rgba(56, 189, 248, 130));

    c.save_png(out_path)
}

/// Render all 4 required 1280x720 showcase preview PNGs into `out_dir`.
pub fn render_all_previews(out_dir: &Path) -> Result<Vec<PathBuf>> {
    fs::create_dir_all(out_dir)?;
    let p1 = out_dir.join("01-grub-boot.png");
    let p2 = out_dir.join("02-plymouth-splash.png");
    let p3 = out_dir.join("03-installer-skin-picker.png");
    let p4 = out_dir.join("04-installer-progress.png");

    render_grub_boot_preview(&p1)?;
    render_plymouth_splash_preview(&p2)?;
    render_installer_skin_picker_preview(&p3)?;
    render_installer_progress_preview(&p4)?;

    Ok(vec![p1, p2, p3, p4])
}

// ============================================================================
// Real GRUB2 & Plymouth PNG Sprite Asset Synthesizer
// ============================================================================

/// Synthesize real PNG sprites required by `grub/ce-os-theme/theme.txt` and `plymouth/ce-os-splash/ce-os.script`.
pub fn render_boot_assets(
    grub_dir: Option<&Path>,
    plymouth_dir: Option<&Path>,
) -> Result<Vec<PathBuf>> {
    let mut created = Vec::new();

    if let Some(dir) = grub_dir {
        fs::create_dir_all(dir)?;

        // background.png (1280x720 obsidian canvas)
        let mut bg = Canvas::new(1280, 720, Rgba::from_hex("#07090D"));
        paint_obsidian_backdrop(&mut bg);
        let bg_p = dir.join("background.png");
        bg.save_png(&bg_p)?;
        created.push(bg_p);

        // logo.png (360x110 transparent emblem + wordmark)
        let mut logo = Canvas::new(360, 110, Rgba::rgba(0, 0, 0, 0));
        draw_orbital_emblem(&mut logo, 68.0, 55.0, 0.56);
        logo.draw_text(132, 34, "ce-os", 5, Rgba::from_hex("#F8FAFC"), true);
        let logo_p = dir.join("logo.png");
        logo.save_png(&logo_p)?;
        created.push(logo_p);

        // select_c.png (active row highlight slice)
        let mut sel = Canvas::new(64, 46, Rgba::rgba(56, 189, 248, 38));
        sel.fill_rect(0, 0, 64, 2, Rgba::from_hex("#38BDF8"));
        sel.fill_rect(0, 44, 64, 2, Rgba::from_hex("#38BDF8"));
        let sel_p = dir.join("select_c.png");
        sel.save_png(&sel_p)?;
        created.push(sel_p);

        // menu_c.png (obsidian container fill)
        let menu = Canvas::new(32, 32, Rgba::rgba(15, 23, 42, 210));
        let menu_p = dir.join("menu_c.png");
        menu.save_png(&menu_p)?;
        created.push(menu_p);

        // progress_bar_c.png & progress_highlight_c.png
        let pbar = Canvas::new(16, 10, Rgba::from_hex("#162033"));
        let pbar_p = dir.join("progress_bar_c.png");
        pbar.save_png(&pbar_p)?;
        created.push(pbar_p);

        let phigh = Canvas::new(16, 10, Rgba::from_hex("#38BDF8"));
        let phigh_p = dir.join("progress_highlight_c.png");
        phigh.save_png(&phigh_p)?;
        created.push(phigh_p);
    }

    if let Some(dir) = plymouth_dir {
        fs::create_dir_all(dir)?;

        // ring_outer.png (192x192)
        let mut ro = Canvas::new(192, 192, Rgba::rgba(0, 0, 0, 0));
        ro.draw_arc_ring(96.0, 96.0, 74.0, 2.5, 0.0, std::f32::consts::TAU, Rgba::rgba(148, 163, 184, 70));
        ro.draw_arc_ring(96.0, 96.0, 74.0, 4.2, -0.8, 1.6, Rgba::from_hex("#38BDF8"));
        ro.draw_arc_ring(96.0, 96.0, 74.0, 3.6, 2.4, 4.0, Rgba::from_hex("#A78BFA"));
        let ro_p = dir.join("ring_outer.png");
        ro.save_png(&ro_p)?;
        created.push(ro_p);

        // ring_inner.png (136x136)
        let mut ri = Canvas::new(136, 136, Rgba::rgba(0, 0, 0, 0));
        ri.draw_arc_ring(68.0, 68.0, 48.0, 2.0, 0.0, std::f32::consts::TAU, Rgba::rgba(56, 189, 248, 55));
        ri.draw_arc_ring(68.0, 68.0, 48.0, 3.5, 0.5, 2.7, Rgba::from_hex("#38BDF8"));
        ri.draw_arc_ring(68.0, 68.0, 48.0, 3.0, 3.6, 5.2, Rgba::from_hex("#A78BFA"));
        ri.fill_circle(68.0, 68.0, 14.0, Rgba::from_hex("#0F172A"));
        ri.draw_arc_ring(68.0, 68.0, 14.0, 2.8, 0.0, std::f32::consts::TAU, Rgba::from_hex("#38BDF8"));
        ri.fill_circle(68.0, 68.0, 5.5, Rgba::from_hex("#F8FAFC"));
        let ri_p = dir.join("ring_inner.png");
        ri.save_png(&ri_p)?;
        created.push(ri_p);

        // orb_cyan.png (28x28)
        let mut oc = Canvas::new(28, 28, Rgba::rgba(0, 0, 0, 0));
        oc.draw_radial_glow(14.0, 14.0, 13.0, Rgba::rgba(56, 189, 248, 170));
        oc.fill_circle(14.0, 14.0, 5.0, Rgba::from_hex("#F8FAFC"));
        let oc_p = dir.join("orb_cyan.png");
        oc.save_png(&oc_p)?;
        created.push(oc_p);

        // orb_violet.png (24x24)
        let mut ov = Canvas::new(24, 24, Rgba::rgba(0, 0, 0, 0));
        ov.draw_radial_glow(12.0, 12.0, 11.0, Rgba::rgba(167, 139, 250, 170));
        ov.fill_circle(12.0, 12.0, 4.5, Rgba::from_hex("#A78BFA"));
        let ov_p = dir.join("orb_violet.png");
        ov.save_png(&ov_p)?;
        created.push(ov_p);

        // logo.png (320x72)
        let mut plogo = Canvas::new(320, 72, Rgba::rgba(0, 0, 0, 0));
        plogo.draw_text_centered(160, 16, "ce-os", 6, Rgba::from_hex("#F8FAFC"), true);
        let plogo_p = dir.join("logo.png");
        plogo.save_png(&plogo_p)?;
        created.push(plogo_p);

        // bar_track.png & bar_fill.png (420x10)
        let mut bt = Canvas::new(420, 10, Rgba::rgba(0, 0, 0, 0));
        bt.fill_rounded_rect(0, 0, 420, 10, 5.0, Rgba::from_hex("#162033"));
        let bt_p = dir.join("bar_track.png");
        bt.save_png(&bt_p)?;
        created.push(bt_p);

        let mut bf = Canvas::new(420, 10, Rgba::rgba(0, 0, 0, 0));
        bf.fill_rounded_rect(0, 0, 420, 10, 5.0, Rgba::from_hex("#38BDF8"));
        let bf_p = dir.join("bar_fill.png");
        bf.save_png(&bf_p)?;
        created.push(bf_p);
    }

    Ok(created)
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(3)).collect();
        out.push_str("...");
        out
    }
}

/// Crisp geometric 5x7 ASCII bitmap font (each row uses lowest 5 bits MSB->LSB).
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        'a' => [0b00000, 0b00000, 0b01110, 0b00001, 0b01111, 0b10001, 0b01111],
        'b' => [0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b11110],
        'c' => [0b00000, 0b00000, 0b01110, 0b10001, 0b10000, 0b10001, 0b01110],
        'd' => [0b00001, 0b00001, 0b01111, 0b10001, 0b10001, 0b10001, 0b01111],
        'e' => [0b00000, 0b00000, 0b01110, 0b10001, 0b11111, 0b10000, 0b01110],
        'f' => [0b00110, 0b01001, 0b01000, 0b11100, 0b01000, 0b01000, 0b01000],
        'g' => [0b00000, 0b01111, 0b10001, 0b10001, 0b01111, 0b00001, 0b01110],
        'h' => [0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b10001],
        'i' => [0b00100, 0b00000, 0b01100, 0b00100, 0b00100, 0b00100, 0b01110],
        'j' => [0b00010, 0b00000, 0b00110, 0b00010, 0b00010, 0b10010, 0b01100],
        'k' => [0b10000, 0b10000, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010],
        'l' => [0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'm' => [0b00000, 0b00000, 0b11010, 0b10101, 0b10101, 0b10101, 0b10001],
        'n' => [0b00000, 0b00000, 0b11110, 0b10001, 0b10001, 0b10001, 0b10001],
        'o' => [0b00000, 0b00000, 0b01110, 0b10001, 0b10001, 0b10001, 0b01110],
        'p' => [0b00000, 0b00000, 0b11110, 0b10001, 0b11110, 0b10000, 0b10000],
        'q' => [0b00000, 0b00000, 0b01111, 0b10001, 0b01111, 0b00001, 0b00001],
        'r' => [0b00000, 0b00000, 0b10110, 0b11001, 0b10000, 0b10000, 0b10000],
        's' => [0b00000, 0b00000, 0b01111, 0b10000, 0b01110, 0b00001, 0b11110],
        't' => [0b01000, 0b01000, 0b11100, 0b01000, 0b01000, 0b01001, 0b00110],
        'u' => [0b00000, 0b00000, 0b10001, 0b10001, 0b10001, 0b10011, 0b01101],
        'v' => [0b00000, 0b00000, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'w' => [0b00000, 0b00000, 0b10001, 0b10001, 0b10101, 0b10101, 0b01010],
        'x' => [0b00000, 0b00000, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001],
        'y' => [0b00000, 0b00000, 0b10001, 0b10001, 0b01111, 0b00001, 0b01110],
        'z' => [0b00000, 0b00000, 0b11111, 0b00010, 0b00100, 0b01000, 0b11111],
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        '=' => [0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000],
        '_' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        ',' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100, 0b01000],
        ':' => [0b00000, 0b01100, 0b01100, 0b00000, 0b01100, 0b01100, 0b00000],
        ';' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b01000],
        '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        '|' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        '[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
        ']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
        '<' => [0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010],
        '>' => [0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000],
        '&' => [0b01100, 0b10010, 0b10100, 0b01000, 0b10101, 0b10010, 0b01101],
        '*' => [0b00000, 0b10101, 0b01110, 0b11111, 0b01110, 0b10101, 0b00000],
        '%' => [0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011],
        '#' => [0b01010, 0b11111, 0b01010, 0b01010, 0b11111, 0b01010, 0b00000],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100],
        '?' => [0b01110, 0b10001, 0b00001, 0b00110, 0b00100, 0b00000, 0b00100],
        '\'' => [0b00100, 0b00100, 0b01000, 0b00000, 0b00000, 0b00000, 0b00000],
        '·' => [0b00000, 0b00000, 0b00000, 0b00100, 0b00000, 0b00000, 0b00000],
        _ => [0b00000; 7],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn generates_valid_1280x720_preview_pngs_and_boot_assets() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ce-preview-test-{nanos}"));
        let previews = render_all_previews(&dir).unwrap();
        assert_eq!(previews.len(), 4);

        for p in &previews {
            let bytes = fs::read(p).unwrap();
            assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
            // Verify IHDR width=1280, height=720
            let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
            let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
            assert_eq!((w, h), (1280, 720));
            assert!(bytes.len() > 8_000, "preview {} unexpectedly small", p.display());
        }

        let assets = render_boot_assets(Some(&dir.join("grub")), Some(&dir.join("plymouth")))
            .unwrap();
        assert!(assets.len() >= 12);

        let _ = fs::remove_dir_all(&dir);
    }
}
