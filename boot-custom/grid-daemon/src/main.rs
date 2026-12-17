//! [neon] `ce-grid-daemon` v0.2.0 — Smooth Native Rust X11 Event-Driven Tiling & Grid Manager (`ce://wm/grid`).
//!
//! Architecture:
//! - Direct `libX11` FFI (zero bloated crates, zero external subprocess polling like `wmctrl`/`xdotool`).
//! - Subscribes to X11 Root `SubstructureNotifyMask | PropertyChangeMask` so opening, closing,
//!   moving, or switching workspaces triggers a debounced re-layout within ~12ms.
//! - Honors EWMH `_NET_WORKAREA` (never overlaps XFCE top bar / bottom dock), subtracts
//!   `_NET_FRAME_EXTENTS` (titlebar/borders), unmaximizes tiled clients via `_NET_WM_STATE`,
//!   and smoothly interpolates geometry with cubic ease-out (`animate_ms`, default 110ms @ 60fps).
//! - Excludes docks, desktop windows, dialogs, menus, splash screens, tooltips, fullscreen,
//!   hidden/minimized windows, and `skip_taskbar` windows.

use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::env;
use std::ffi::{c_char, c_int, c_long, c_uchar, c_uint, c_ulong, c_void, CString};
use std::fs;
use std::path::PathBuf;
use std::ptr;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LayoutMode {
    Auto,
    Grid,
    MasterStack,
    Columns,
    Rows,
    Float,
}

impl LayoutMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "grid" => Some(Self::Grid),
            "master-stack" | "master" | "bsp" => Some(Self::MasterStack),
            "columns" | "cols" => Some(Self::Columns),
            "rows" => Some(Self::Rows),
            "float" | "floating" | "off" => Some(Self::Float),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Grid => "grid",
            Self::MasterStack => "master-stack",
            Self::Columns => "columns",
            Self::Rows => "rows",
            Self::Float => "float",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GridConfig {
    #[serde(default = "def_true")]
    pub enabled: bool,
    #[serde(default = "def_mode")]
    pub mode: LayoutMode,
    #[serde(default = "def_gap")]
    pub gap: i32,
    #[serde(default = "def_gap")]
    pub outer_gap: i32,
    #[serde(default = "def_anim")]
    pub animate_ms: u64,
    #[serde(default = "def_ratio")]
    pub master_ratio: f32,
}

fn def_true() -> bool { true }
fn def_mode() -> LayoutMode { LayoutMode::Auto }
fn def_gap() -> i32 { 10 }
fn def_anim() -> u64 { 110 }
fn def_ratio() -> f32 { 0.56 }

impl Default for GridConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: LayoutMode::Auto,
            gap: 10,
            outer_gap: 10,
            animate_ms: 110,
            master_ratio: 0.56,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameExtents {
    pub left: i32,
    pub right: i32,
    pub top: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn inset_frame(self, f: FrameExtents) -> Rect {
        Rect {
            x: self.x,
            y: self.y,
            w: (self.w - f.left - f.right).max(120),
            h: (self.h - f.top - f.bottom).max(80),
        }
    }
}

/// Smooth cubic ease-out interpolation `t in [0.0, 1.0]` -> `[0.0, 1.0]`.
pub fn ease_out_cubic(t: f32) -> f32 {
    let c = t.clamp(0.0, 1.0);
    1.0 - (1.0 - c).powi(3)
}

pub fn lerp_rect(from: Rect, to: Rect, t: f32) -> Rect {
    let e = ease_out_cubic(t);
    Rect {
        x: from.x + ((to.x - from.x) as f32 * e).round() as i32,
        y: from.y + ((to.y - from.y) as f32 * e).round() as i32,
        w: (from.w + ((to.w - from.w) as f32 * e).round() as i32).max(120),
        h: (from.h + ((to.h - from.h) as f32 * e).round() as i32).max(80),
    }
}

/// Deterministic adaptive grid/tiling geometry engine.
/// Produces exact non-overlapping rectangles inside `workarea` with outer & inner gaps.
pub fn compute_layout(workarea: Rect, count: usize, cfg: &GridConfig) -> Vec<Rect> {
    if count == 0 || !cfg.enabled || cfg.mode == LayoutMode::Float {
        return Vec::new();
    }
    let og = cfg.outer_gap.max(0);
    let g = cfg.gap.max(0);
    let ax = workarea.x + og;
    let ay = workarea.y + og;
    let aw = (workarea.w - 2 * og).max(200);
    let ah = (workarea.h - 2 * og).max(160);

    if count == 1 {
        return vec![Rect { x: ax, y: ay, w: aw, h: ah }];
    }

    let effective_mode = match cfg.mode {
        LayoutMode::Auto => match count {
            2 => LayoutMode::Columns,
            3 => LayoutMode::MasterStack,
            _ => LayoutMode::Grid,
        },
        other => other,
    };

    match effective_mode {
        LayoutMode::Columns => {
            let n = count as i32;
            let total_gaps = g * (n - 1);
            let base_w = ((aw - total_gaps) / n).max(120);
            let mut out = Vec::with_capacity(count);
            let mut cur_x = ax;
            for i in 0..count {
                let w = if i + 1 == count { (ax + aw) - cur_x } else { base_w };
                out.push(Rect { x: cur_x, y: ay, w: w.max(120), h: ah });
                cur_x += w + g;
            }
            out
        }
        LayoutMode::Rows => {
            let n = count as i32;
            let total_gaps = g * (n - 1);
            let base_h = ((ah - total_gaps) / n).max(80);
            let mut out = Vec::with_capacity(count);
            let mut cur_y = ay;
            for i in 0..count {
                let h = if i + 1 == count { (ay + ah) - cur_y } else { base_h };
                out.push(Rect { x: ax, y: cur_y, w: aw, h: h.max(80) });
                cur_y += h + g;
            }
            out
        }
        LayoutMode::MasterStack => {
            let ratio = cfg.master_ratio.clamp(0.35, 0.75);
            let master_w = (((aw - g) as f32) * ratio).round() as i32;
            let stack_x = ax + master_w + g;
            let stack_w = (ax + aw - stack_x).max(120);
            let stack_n = (count - 1) as i32;
            let stack_h_base = ((ah - g * (stack_n - 1)) / stack_n).max(80);
            let mut out = Vec::with_capacity(count);
            out.push(Rect { x: ax, y: ay, w: master_w.max(120), h: ah });
            let mut cur_y = ay;
            for i in 0..(count - 1) {
                let h = if i + 1 == count - 1 { (ay + ah) - cur_y } else { stack_h_base };
                out.push(Rect { x: stack_x, y: cur_y, w: stack_w, h: h.max(80) });
                cur_y += h + g;
            }
            out
        }
        LayoutMode::Grid | LayoutMode::Auto => {
            let cols = (count as f64).sqrt().ceil() as usize;
            let rows = (count + cols - 1) / cols;
            let base_h = ((ah - g * (rows as i32 - 1)) / rows as i32).max(80);
            let mut out = Vec::with_capacity(count);
            let mut idx = 0usize;
            let mut cur_y = ay;
            for r in 0..rows {
                let remaining = count - idx;
                let row_cols = remaining.min(cols);
                let h = if r + 1 == rows { (ay + ah) - cur_y } else { base_h };
                let base_w = ((aw - g * (row_cols as i32 - 1)) / row_cols as i32).max(120);
                let mut cur_x = ax;
                for c in 0..row_cols {
                    let w = if c + 1 == row_cols { (ax + aw) - cur_x } else { base_w };
                    out.push(Rect { x: cur_x, y: cur_y, w: w.max(120), h: h.max(80) });
                    cur_x += w + g;
                    idx += 1;
                }
                cur_y += h + g;
            }
            out
        }
        LayoutMode::Float => Vec::new(),
    }
}

pub fn config_path() -> PathBuf {
    if let Ok(dir) = env::var("CE_OS_CONFIG_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir).join("grid.json");
        }
    }
    let home = env::var("HOME").unwrap_or_else(|_| "/home/defab".into());
    PathBuf::from(home).join(".config/ce-os/grid.json")
}

pub fn load_config() -> GridConfig {
    let p = config_path();
    if let Ok(raw) = fs::read_to_string(&p) {
        if let Ok(cfg) = serde_json::from_str::<GridConfig>(&raw) {
            return cfg;
        }
    }
    GridConfig::default()
}

pub fn save_config(cfg: &GridConfig) {
    let p = config_path();
    if let Some(par) = p.parent() {
        let _ = fs::create_dir_all(par);
    }
    let tmp = p.with_extension("json.tmp");
    if let Ok(raw) = serde_json::to_string_pretty(cfg) {
        if fs::write(&tmp, raw + "\n").is_ok() {
            let _ = fs::rename(&tmp, &p);
        }
    }
}

fn announce_registry(cfg: &GridConfig) {
    let reg_dir = env::var("CE_CELL_REGISTRY_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/run/ce-os/cell-registry"));
    if fs::create_dir_all(&reg_dir).is_err() {
        return;
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let rec = json!({
        "schema": "ce-cell-registry/v1",
        "cell": "ui.grid.tiling",
        "capability": "ui.grid.tiling",
        "ce_uri": "ce://wm/grid",
        "mode": cfg.mode.as_str(),
        "enabled": cfg.enabled,
        "gap": cfg.gap,
        "animate_ms": cfg.animate_ms,
        "pid": std::process::id(),
        "status": "live",
        "announced_unix": now,
    });
    let tmp = reg_dir.join("ui.grid.tiling.cell.json.tmp");
    let dst = reg_dir.join("ui.grid.tiling.cell.json");
    if fs::write(&tmp, serde_json::to_string_pretty(&rec).unwrap_or_default() + "\n").is_ok() {
        let _ = fs::rename(&tmp, &dst);
    }
}

// ── Native X11 FFI (libX11) ────────────────────────────────────────────────────

type XDisplay = c_void;
type XWindow = c_ulong;
type XAtom = c_ulong;

const SUBSTRUCTURE_NOTIFY_MASK: c_long = 1 << 19;
const PROPERTY_CHANGE_MASK: c_long = 1 << 22;
const SUBSTRUCTURE_REDIRECT_MASK: c_long = 1 << 20;
const ANY_PROPERTY_TYPE: XAtom = 0;
const CLIENT_MESSAGE: c_int = 33;
const MAP_NOTIFY: c_int = 19;
const UNMAP_NOTIFY: c_int = 18;
const DESTROY_NOTIFY: c_int = 17;
const PROPERTY_NOTIFY: c_int = 28;
const CONFIGURE_NOTIFY: c_int = 22;
const IS_VIEWABLE: c_int = 2;

#[repr(C)]
struct XWindowAttributes {
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
    border_width: c_int,
    depth: c_int,
    visual: *mut c_void,
    root: XWindow,
    class: c_int,
    bit_gravity: c_int,
    win_gravity: c_int,
    backing_store: c_int,
    backing_planes: c_ulong,
    backing_pixel: c_ulong,
    save_under: c_int,
    colormap: c_ulong,
    map_installed: c_int,
    map_state: c_int,
    all_event_masks: c_long,
    your_event_mask: c_long,
    do_not_propagate_mask: c_long,
    override_redirect: c_int,
    screen: *mut c_void,
}

#[repr(C)]
struct XClientMessageEvent {
    type_: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut XDisplay,
    window: XWindow,
    message_type: XAtom,
    format: c_int,
    data: [c_long; 5],
}

#[repr(C)]
union XEvent {
    type_: c_int,
    client_message: std::mem::ManuallyDrop<XClientMessageEvent>,
    pad: [c_long; 24],
}

#[link(name = "X11")]
extern "C" {
    fn XOpenDisplay(display_name: *const c_char) -> *mut XDisplay;
    fn XCloseDisplay(display: *mut XDisplay) -> c_int;
    fn XDefaultScreen(display: *mut XDisplay) -> c_int;
    fn XRootWindow(display: *mut XDisplay, screen: c_int) -> XWindow;
    fn XDisplayWidth(display: *mut XDisplay, screen: c_int) -> c_int;
    fn XDisplayHeight(display: *mut XDisplay, screen: c_int) -> c_int;
    fn XInternAtom(display: *mut XDisplay, atom_name: *const c_char, only_if_exists: c_int) -> XAtom;
    fn XSelectInput(display: *mut XDisplay, w: XWindow, event_mask: c_long) -> c_int;
    fn XPending(display: *mut XDisplay) -> c_int;
    fn XNextEvent(display: *mut XDisplay, event_return: *mut XEvent) -> c_int;
    fn XGetWindowProperty(
        display: *mut XDisplay,
        w: XWindow,
        property: XAtom,
        long_offset: c_long,
        long_length: c_long,
        delete: c_int,
        req_type: XAtom,
        actual_type_return: *mut XAtom,
        actual_format_return: *mut c_int,
        nitems_return: *mut c_ulong,
        bytes_after_return: *mut c_ulong,
        prop_return: *mut *mut c_uchar,
    ) -> c_int;
    fn XGetWindowAttributes(display: *mut XDisplay, w: XWindow, attrs: *mut XWindowAttributes) -> c_int;
    fn XTranslateCoordinates(
        display: *mut XDisplay,
        src_w: XWindow,
        dest_w: XWindow,
        src_x: c_int,
        src_y: c_int,
        dest_x_return: *mut c_int,
        dest_y_return: *mut c_int,
        child_return: *mut XWindow,
    ) -> c_int;
    fn XMoveResizeWindow(display: *mut XDisplay, w: XWindow, x: c_int, y: c_int, width: c_uint, height: c_uint) -> c_int;
    fn XSendEvent(display: *mut XDisplay, w: XWindow, propagate: c_int, event_mask: c_long, event_send: *mut XEvent) -> c_int;
    fn XFree(data: *mut c_void) -> c_int;
    fn XFlush(display: *mut XDisplay) -> c_int;
    fn XSetErrorHandler(handler: extern "C" fn(*mut XDisplay, *mut c_void) -> c_int) -> *mut c_void;
}

extern "C" fn ignore_x11_error(_dpy: *mut XDisplay, _err: *mut c_void) -> c_int {
    // Windows frequently close mid-arrangement; never crash on BadWindow!
    0
}

struct X11Atoms {
    net_client_list: XAtom,
    net_current_desktop: XAtom,
    net_wm_desktop: XAtom,
    net_workarea: XAtom,
    net_wm_window_type: XAtom,
    net_wm_window_type_normal: XAtom,
    net_wm_window_type_desktop: XAtom,
    net_wm_window_type_dock: XAtom,
    net_wm_window_type_dialog: XAtom,
    net_wm_window_type_utility: XAtom,
    net_wm_window_type_splash: XAtom,
    net_wm_window_type_menu: XAtom,
    net_wm_window_type_notification: XAtom,
    net_wm_state: XAtom,
    net_wm_state_fullscreen: XAtom,
    net_wm_state_hidden: XAtom,
    net_wm_state_skip_taskbar: XAtom,
    net_wm_state_modal: XAtom,
    net_wm_state_above: XAtom,
    net_wm_state_max_vert: XAtom,
    net_wm_state_max_horz: XAtom,
    net_frame_extents: XAtom,
}

struct X11Grid {
    dpy: *mut XDisplay,
    screen: c_int,
    root: XWindow,
    atoms: X11Atoms,
    last_geom: HashMap<XWindow, Rect>,
}

impl X11Grid {
    fn open() -> Result<Self, String> {
        unsafe {
            XSetErrorHandler(ignore_x11_error);
            let dpy = XOpenDisplay(ptr::null());
            if dpy.is_null() {
                return Err("Could not open X11 DISPLAY (is Xorg running?)".into());
            }
            let screen = XDefaultScreen(dpy);
            let root = XRootWindow(dpy, screen);
            let intern = |name: &str| -> XAtom {
                let c = CString::new(name).unwrap();
                XInternAtom(dpy, c.as_ptr(), 0)
            };
            let atoms = X11Atoms {
                net_client_list: intern("_NET_CLIENT_LIST"),
                net_current_desktop: intern("_NET_CURRENT_DESKTOP"),
                net_wm_desktop: intern("_NET_WM_DESKTOP"),
                net_workarea: intern("_NET_WORKAREA"),
                net_wm_window_type: intern("_NET_WM_WINDOW_TYPE"),
                net_wm_window_type_normal: intern("_NET_WM_WINDOW_TYPE_NORMAL"),
                net_wm_window_type_desktop: intern("_NET_WM_WINDOW_TYPE_DESKTOP"),
                net_wm_window_type_dock: intern("_NET_WM_WINDOW_TYPE_DOCK"),
                net_wm_window_type_dialog: intern("_NET_WM_WINDOW_TYPE_DIALOG"),
                net_wm_window_type_utility: intern("_NET_WM_WINDOW_TYPE_UTILITY"),
                net_wm_window_type_splash: intern("_NET_WM_WINDOW_TYPE_SPLASH"),
                net_wm_window_type_menu: intern("_NET_WM_WINDOW_TYPE_MENU"),
                net_wm_window_type_notification: intern("_NET_WM_WINDOW_TYPE_NOTIFICATION"),
                net_wm_state: intern("_NET_WM_STATE"),
                net_wm_state_fullscreen: intern("_NET_WM_STATE_FULLSCREEN"),
                net_wm_state_hidden: intern("_NET_WM_STATE_HIDDEN"),
                net_wm_state_skip_taskbar: intern("_NET_WM_STATE_SKIP_TASKBAR"),
                net_wm_state_modal: intern("_NET_WM_STATE_MODAL"),
                net_wm_state_above: intern("_NET_WM_STATE_ABOVE"),
                net_wm_state_max_vert: intern("_NET_WM_STATE_MAXIMIZED_VERT"),
                net_wm_state_max_horz: intern("_NET_WM_STATE_MAXIMIZED_HORZ"),
                net_frame_extents: intern("_NET_FRAME_EXTENTS"),
            };
            XSelectInput(dpy, root, SUBSTRUCTURE_NOTIFY_MASK | PROPERTY_CHANGE_MASK);
            XFlush(dpy);
            Ok(Self {
                dpy,
                screen,
                root,
                atoms,
                last_geom: HashMap::new(),
            })
        }
    }

    fn get_u32_prop(&self, win: XWindow, prop: XAtom, max_items: c_long) -> Vec<u64> {
        unsafe {
            let mut actual_type: XAtom = 0;
            let mut actual_format: c_int = 0;
            let mut nitems: c_ulong = 0;
            let mut bytes_after: c_ulong = 0;
            let mut data: *mut c_uchar = ptr::null_mut();
            let rc = XGetWindowProperty(
                self.dpy,
                win,
                prop,
                0,
                max_items,
                0,
                ANY_PROPERTY_TYPE,
                &mut actual_type,
                &mut actual_format,
                &mut nitems,
                &mut bytes_after,
                &mut data,
            );
            if rc != 0 || data.is_null() || actual_format != 32 || nitems == 0 {
                if !data.is_null() {
                    XFree(data as *mut c_void);
                }
                return Vec::new();
            }
            let slice = std::slice::from_raw_parts(data as *const c_ulong, nitems as usize);
            let out: Vec<u64> = slice.iter().map(|&v| v as u64).collect();
            XFree(data as *mut c_void);
            out
        }
    }

    fn current_desktop(&self) -> u64 {
        self.get_u32_prop(self.root, self.atoms.net_current_desktop, 1)
            .first()
            .copied()
            .unwrap_or(0)
    }

    fn workarea_for(&self, desktop: u64) -> Rect {
        let vals = self.get_u32_prop(self.root, self.atoms.net_workarea, 64);
        let idx = (desktop as usize) * 4;
        if idx + 3 < vals.len() && vals[idx + 2] > 100 && vals[idx + 3] > 100 {
            return Rect {
                x: vals[idx] as i32,
                y: vals[idx + 1] as i32,
                w: vals[idx + 2] as i32,
                h: vals[idx + 3] as i32,
            };
        }
        unsafe {
            Rect {
                x: 0,
                y: 34,
                w: XDisplayWidth(self.dpy, self.screen),
                h: (XDisplayHeight(self.dpy, self.screen) - 96).max(200),
            }
        }
    }

    fn is_tileable(&self, win: XWindow, desktop: u64) -> bool {
        // 1. Check desktop assignment (skip sticky 0xFFFF_FFFF & other workspaces)
        let wdesk = self
            .get_u32_prop(win, self.atoms.net_wm_desktop, 1)
            .first()
            .copied()
            .unwrap_or(desktop);
        if wdesk != desktop {
            return false;
        }
        // 2. Check window attributes (must be viewable and not override-redirect)
        unsafe {
            let mut attrs: XWindowAttributes = std::mem::zeroed();
            if XGetWindowAttributes(self.dpy, win, &mut attrs) == 0 {
                return false;
            }
            if attrs.map_state != IS_VIEWABLE || attrs.override_redirect != 0 {
                return false;
            }
        }
        // 3. Filter window types (allow NORMAL or unset; reject docks/desktop/dialogs/menus/etc.)
        let types = self.get_u32_prop(win, self.atoms.net_wm_window_type, 16);
        if !types.is_empty() {
            let has_normal = types.iter().any(|&t| t == self.atoms.net_wm_window_type_normal as u64);
            let forbidden = types.iter().any(|&t| {
                let a = t as XAtom;
                a == self.atoms.net_wm_window_type_desktop
                    || a == self.atoms.net_wm_window_type_dock
                    || a == self.atoms.net_wm_window_type_dialog
                    || a == self.atoms.net_wm_window_type_utility
                    || a == self.atoms.net_wm_window_type_splash
                    || a == self.atoms.net_wm_window_type_menu
                    || a == self.atoms.net_wm_window_type_notification
            });
            if forbidden && !has_normal {
                return false;
            }
        }
        // 4. Filter window states (skip fullscreen, hidden/minimized, modal, skip_taskbar, always-above)
        let states = self.get_u32_prop(win, self.atoms.net_wm_state, 32);
        for s in states {
            let a = s as XAtom;
            if a == self.atoms.net_wm_state_fullscreen
                || a == self.atoms.net_wm_state_hidden
                || a == self.atoms.net_wm_state_skip_taskbar
                || a == self.atoms.net_wm_state_modal
                || a == self.atoms.net_wm_state_above
            {
                return false;
            }
        }
        true
    }

    fn frame_extents(&self, win: XWindow) -> FrameExtents {
        let v = self.get_u32_prop(win, self.atoms.net_frame_extents, 4);
        if v.len() >= 4 {
            FrameExtents {
                left: v[0] as i32,
                right: v[1] as i32,
                top: v[2] as i32,
                bottom: v[3] as i32,
            }
        } else {
            FrameExtents::default()
        }
    }

    fn current_rect(&self, win: XWindow) -> Option<Rect> {
        unsafe {
            let mut attrs: XWindowAttributes = std::mem::zeroed();
            if XGetWindowAttributes(self.dpy, win, &mut attrs) == 0 {
                return None;
            }
            let mut rx: c_int = 0;
            let mut ry: c_int = 0;
            let mut child: XWindow = 0;
            XTranslateCoordinates(self.dpy, win, self.root, 0, 0, &mut rx, &mut ry, &mut child);
            Some(Rect {
                x: rx,
                y: ry,
                w: attrs.width,
                h: attrs.height,
            })
        }
    }

    fn unmaximize(&self, win: XWindow) {
        let states = self.get_u32_prop(win, self.atoms.net_wm_state, 32);
        let is_max = states.iter().any(|&s| {
            let a = s as XAtom;
            a == self.atoms.net_wm_state_max_vert || a == self.atoms.net_wm_state_max_horz
        });
        if !is_max {
            return;
        }
        unsafe {
            let mut ev = XEvent {
                client_message: std::mem::ManuallyDrop::new(XClientMessageEvent {
                    type_: CLIENT_MESSAGE,
                    serial: 0,
                    send_event: 1,
                    display: self.dpy,
                    window: win,
                    message_type: self.atoms.net_wm_state,
                    format: 32,
                    data: [
                        0, // _NET_WM_STATE_REMOVE
                        self.atoms.net_wm_state_max_vert as c_long,
                        self.atoms.net_wm_state_max_horz as c_long,
                        1,
                        0,
                    ],
                }),
            };
            XSendEvent(
                self.dpy,
                self.root,
                0,
                SUBSTRUCTURE_REDIRECT_MASK | SUBSTRUCTURE_NOTIFY_MASK,
                &mut ev,
            );
        }
    }

    fn tileable_windows(&self, desktop: u64) -> Vec<XWindow> {
        let clients = self.get_u32_prop(self.root, self.atoms.net_client_list, 256);
        clients
            .into_iter()
            .map(|w| w as XWindow)
            .filter(|&w| self.is_tileable(w, desktop))
            .collect()
    }

    fn arrange(&mut self, cfg: &GridConfig) -> usize {
        if !cfg.enabled || cfg.mode == LayoutMode::Float {
            return 0;
        }
        let desktop = self.current_desktop();
        let workarea = self.workarea_for(desktop);
        let wins = self.tileable_windows(desktop);
        if wins.is_empty() {
            return 0;
        }
        let slots = compute_layout(workarea, wins.len(), cfg);
        let mut targets: Vec<(XWindow, Rect, Rect)> = Vec::with_capacity(wins.len());
        let mut any_changed = false;

        for (w, slot) in wins.iter().zip(slots.iter()) {
            let fe = self.frame_extents(*w);
            let target = slot.inset_frame(fe);
            let prev = self
                .last_geom
                .get(w)
                .copied()
                .or_else(|| self.current_rect(*w))
                .unwrap_or(target);
            if (prev.x - target.x).abs() > 2
                || (prev.y - target.y).abs() > 2
                || (prev.w - target.w).abs() > 2
                || (prev.h - target.h).abs() > 2
            {
                any_changed = true;
            }
            targets.push((*w, prev, target));
        }

        if !any_changed {
            return wins.len();
        }

        for &(w, _, _) in &targets {
            self.unmaximize(w);
        }

        let steps = if cfg.animate_ms >= 24 {
            ((cfg.animate_ms / 16) as usize).clamp(2, 12)
        } else {
            1
        };

        for step in 1..=steps {
            let t = step as f32 / steps as f32;
            unsafe {
                for &(w, from, to) in &targets {
                    let r = if step == steps { to } else { lerp_rect(from, to, t) };
                    XMoveResizeWindow(self.dpy, w, r.x, r.y, r.w as c_uint, r.h as c_uint);
                }
                XFlush(self.dpy);
            }
            if step < steps {
                thread::sleep(Duration::from_millis(16));
            }
        }

        for (w, _, to) in targets {
            self.last_geom.insert(w, to);
        }
        wins.len()
    }

    fn run_loop(&mut self) {
        let mut cfg = load_config();
        announce_registry(&cfg);
        let mut last_cfg_check = Instant::now();
        let mut dirty = true;
        let mut last_event = Instant::now();

        loop {
            // Drain all pending X11 events immediately
            let mut got_event = false;
            unsafe {
                while XPending(self.dpy) > 0 {
                    let mut ev: XEvent = std::mem::zeroed();
                    XNextEvent(self.dpy, &mut ev);
                    let ty = ev.type_;
                    if ty == MAP_NOTIFY
                        || ty == UNMAP_NOTIFY
                        || ty == DESTROY_NOTIFY
                        || ty == PROPERTY_NOTIFY
                    {
                        got_event = true;
                        dirty = true;
                        last_event = Instant::now();
                    } else if ty == CONFIGURE_NOTIFY {
                        // Ignore our own configure noise unless client list changed
                    }
                }
            }

            // Hot-reload ~/.config/ce-os/grid.json every 500ms
            if last_cfg_check.elapsed() >= Duration::from_millis(500) {
                last_cfg_check = Instant::now();
                let new_cfg = load_config();
                if new_cfg.enabled != cfg.enabled
                    || new_cfg.mode != cfg.mode
                    || new_cfg.gap != cfg.gap
                    || new_cfg.outer_gap != cfg.outer_gap
                    || new_cfg.animate_ms != cfg.animate_ms
                {
                    cfg = new_cfg;
                    announce_registry(&cfg);
                    dirty = true;
                }
            }

            // Debounce 12ms after burst of X11 map/unmap/destroy events for instant silky arrangement!
            if dirty && last_event.elapsed() >= Duration::from_millis(12) {
                self.arrange(&cfg);
                dirty = false;
            }

            if !got_event {
                thread::sleep(Duration::from_millis(16));
            }
        }
    }
}

impl Drop for X11Grid {
    fn drop(&mut self) {
        unsafe {
            if !self.dpy.is_null() {
                XCloseDisplay(self.dpy);
            }
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("run");

    match cmd {
        "status" => {
            let cfg = load_config();
            let sample = compute_layout(Rect { x: 0, y: 32, w: 1920, h: 992 }, 3, &cfg);
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "cap": "ui.grid.tiling",
                    "ce_uri": "ce://wm/grid",
                    "config_path": config_path(),
                    "config": cfg,
                    "sample_3win_1080p": sample.iter().map(|r| json!({"x": r.x, "y": r.y, "w": r.w, "h": r.h})).collect::<Vec<_>>(),
                }))
                .unwrap()
            );
        }
        "layout" => {
            let Some(m) = args.get(1).and_then(|s| LayoutMode::parse(s)) else {
                eprintln!("usage: ce-grid-daemon layout <auto|grid|master-stack|columns|rows|float>");
                std::process::exit(2);
            };
            let mut cfg = load_config();
            cfg.mode = m;
            cfg.enabled = m != LayoutMode::Float;
            save_config(&cfg);
            announce_registry(&cfg);
            println!("{}", serde_json::to_string_pretty(&cfg).unwrap());
        }
        "toggle" => {
            let mut cfg = load_config();
            cfg.enabled = !cfg.enabled;
            save_config(&cfg);
            announce_registry(&cfg);
            println!("{}", serde_json::to_string_pretty(&cfg).unwrap());
        }
        "arrange-once" => {
            let cfg = load_config();
            match X11Grid::open() {
                Ok(mut g) => {
                    let n = g.arrange(&cfg);
                    println!("{}", json!({"ok": true, "arranged": n, "mode": cfg.mode.as_str()}));
                }
                Err(e) => {
                    eprintln!("ce-grid-daemon: {e}");
                    std::process::exit(1);
                }
            }
        }
        "run" | "daemon" => {
            match X11Grid::open() {
                Ok(mut g) => g.run_loop(),
                Err(e) => {
                    eprintln!("ce-grid-daemon: {e}");
                    std::process::exit(1);
                }
            }
        }
        "-h" | "--help" | "help" => {
            println!("ce-grid-daemon — Smooth Native Rust X11 Tiling & Grid Manager (ce://wm/grid)\n\nCommands:\n  run                         Start event-driven X11 auto-tiling daemon\n  arrange-once                Arrange current workspace windows once\n  layout <mode>               Set mode: auto|grid|master-stack|columns|rows|float\n  toggle                      Toggle auto-tiling enabled/disabled\n  status                      Print JSON status and config");
        }
        _ => {
            eprintln!("ce-grid-daemon: unknown command '{cmd}' (use --help)");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wa_1080p() -> Rect {
        Rect { x: 0, y: 32, w: 1920, h: 992 }
    }

    fn rects_overlap(a: Rect, b: Rect) -> bool {
        a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y
    }

    #[test]
    fn auto_layout_handles_0_to_6_windows_without_overlap_or_overflow() {
        let wa = wa_1080p();
        let cfg = GridConfig::default();
        assert!(compute_layout(wa, 0, &cfg).is_empty());

        for n in 1..=6 {
            let rects = compute_layout(wa, n, &cfg);
            assert_eq!(rects.len(), n, "count mismatch for n={n}");
            for (i, r) in rects.iter().enumerate() {
                assert!(r.x >= wa.x + cfg.outer_gap, "n={n} i={i} left overflow: {r:?}");
                assert!(r.y >= wa.y + cfg.outer_gap, "n={n} i={i} top overflow: {r:?}");
                assert!(r.x + r.w <= wa.x + wa.w - cfg.outer_gap, "n={n} i={i} right overflow: {r:?}");
                assert!(r.y + r.h <= wa.y + wa.h - cfg.outer_gap, "n={n} i={i} bottom overflow: {r:?}");
                for j in (i + 1)..rects.len() {
                    assert!(!rects_overlap(*r, rects[j]), "n={n} overlap between {i} and {j}: {r:?} vs {:?}", rects[j]);
                }
            }
        }
    }

    #[test]
    fn three_windows_uses_master_stack_and_five_stretches_last_row() {
        let wa = wa_1080p();
        let cfg = GridConfig::default();
        // 3 windows: master on left (full height), 2 stacked on right
        let r3 = compute_layout(wa, 3, &cfg);
        assert_eq!(r3[0].h, wa.h - 2 * cfg.outer_gap);
        assert_eq!(r3[1].x, r3[2].x);
        assert!(r3[2].y > r3[1].y);

        // 5 windows: 3 on top row, 2 stretched cleanly across full width on bottom row!
        let r5 = compute_layout(wa, 5, &cfg);
        assert_eq!(r5[3].y, r5[4].y);
        assert_eq!(r5[4].x + r5[4].w, wa.x + wa.w - cfg.outer_gap);
    }

    #[test]
    fn ease_out_and_frame_inset_behave_deterministically() {
        assert!((ease_out_cubic(0.0) - 0.0).abs() < 1e-6);
        assert!((ease_out_cubic(1.0) - 1.0).abs() < 1e-6);
        assert!(ease_out_cubic(0.5) > 0.8);

        let slot = Rect { x: 10, y: 42, w: 945, h: 972 };
        let inner = slot.inset_frame(FrameExtents { left: 2, right: 2, top: 30, bottom: 2 });
        assert_eq!(inner, Rect { x: 10, y: 42, w: 941, h: 940 });
    }

    #[test]
    fn float_mode_and_disabled_skip_tiling() {
        let wa = wa_1080p();
        let mut cfg = GridConfig::default();
        cfg.mode = LayoutMode::Float;
        assert!(compute_layout(wa, 4, &cfg).is_empty());
        cfg.mode = LayoutMode::Auto;
        cfg.enabled = false;
        assert!(compute_layout(wa, 4, &cfg).is_empty());
    }
}
