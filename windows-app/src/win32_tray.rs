//! Native Windows 10/11 System Tray (`Shell_NotifyIconW`) + Win11 DWM Fluent Light-Theme
//! titlebar integration (`DwmSetWindowAttribute`).
//!
//! Compiles with real Win32 FFI on `target_os = "windows"` and safe zero-overhead stubs on Unix
//! so unit tests and cross-platform builds remain 100% clean.

#[derive(Clone, Debug)]
pub struct TrayStatus {
    pub active: bool,
    pub tooltip: String,
}

#[cfg(target_os = "windows")]
mod imp {
    use super::TrayStatus;
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::Mutex;

    type Hwnd = *mut c_void;
    type Hicon = *mut c_void;
    type Hinstance = *mut c_void;

    const NIM_ADD: u32 = 0x0000_0000;
    const NIM_MODIFY: u32 = 0x0000_0001;
    const NIM_DELETE: u32 = 0x0000_0002;

    const NIF_MESSAGE: u32 = 0x0000_0001;
    const NIF_ICON: u32 = 0x0000_0002;
    const NIF_TIP: u32 = 0x0000_0004;

    const WM_APP: u32 = 0x8000;
    const WM_TRAY_CALLBACK: u32 = WM_APP + 101;
    const IDI_APPLICATION: *const u16 = 32512 as *const u16;
    const HWND_MESSAGE: Hwnd = (-3isize) as Hwnd;

    // Windows 11 DWM attributes
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
    const DWMSBT_MAINWINDOW: u32 = 2; // Mica

    #[repr(C)]
    struct NotifyIconDataW {
        cb_size: u32,
        hwnd: Hwnd,
        u_id: u32,
        u_flags: u32,
        u_callback_message: u32,
        h_icon: Hicon,
        sz_tip: [u16; 128],
        dw_state: u32,
        dw_state_mask: u32,
        sz_info: [u16; 256],
        u_timeout_or_version: u32,
        sz_info_title: [u16; 64],
        dw_info_flags: u32,
        guid_item: [u8; 16],
        h_balloon_icon: Hicon,
    }

    extern "system" {
        fn Shell_NotifyIconW(dw_message: u32, lp_data: *const NotifyIconDataW) -> i32;
        fn LoadIconW(h_instance: Hinstance, lp_icon_name: *const u16) -> Hicon;
        fn CreateWindowExW(
            dw_ex_style: u32,
            lp_class_name: *const u16,
            lp_window_name: *const u16,
            dw_style: u32,
            x: i32,
            y: i32,
            n_width: i32,
            n_height: i32,
            h_wnd_parent: Hwnd,
            h_menu: *mut c_void,
            h_instance: Hinstance,
            lp_param: *mut c_void,
        ) -> Hwnd;
        fn DestroyWindow(hwnd: Hwnd) -> i32;
        fn GetActiveWindow() -> Hwnd;
        fn DwmSetWindowAttribute(
            hwnd: Hwnd,
            dw_attribute: u32,
            pv_attribute: *const c_void,
            cb_attribute: u32,
        ) -> i32;
    }

    struct TrayHandle {
        hwnd: usize,
        added: bool,
    }

    static TRAY: Mutex<TrayHandle> = Mutex::new(TrayHandle {
        hwnd: 0,
        added: false,
    });

    fn encode_tip(tip: &str) -> [u16; 128] {
        let mut buf = [0u16; 128];
        for (idx, code) in tip.encode_utf16().take(127).enumerate() {
            buf[idx] = code;
        }
        buf
    }

    pub fn ensure_tray_icon(tooltip: &str) -> TrayStatus {
        let mut guard = TRAY.lock().unwrap();
        if guard.hwnd == 0 {
            let class_w: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let title_w: Vec<u16> = "ce-os-windows-tray\0".encode_utf16().collect();
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
                    class_w.as_ptr(),
                    title_w.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            if hwnd.is_null() {
                return TrayStatus {
                    active: false,
                    tooltip: tooltip.to_string(),
                };
            }
            guard.hwnd = hwnd as usize;
        }

        let hwnd = guard.hwnd as Hwnd;
        let icon = unsafe { LoadIconW(ptr::null_mut(), IDI_APPLICATION) };
        let nid = NotifyIconDataW {
            cb_size: std::mem::size_of::<NotifyIconDataW>() as u32,
            hwnd,
            u_id: 1,
            u_flags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            u_callback_message: WM_TRAY_CALLBACK,
            h_icon: icon,
            sz_tip: encode_tip(tooltip),
            dw_state: 0,
            dw_state_mask: 0,
            sz_info: [0u16; 256],
            u_timeout_or_version: 0,
            sz_info_title: [0u16; 64],
            dw_info_flags: 0,
            guid_item: [0u8; 16],
            h_balloon_icon: ptr::null_mut(),
        };

        let op = if guard.added { NIM_MODIFY } else { NIM_ADD };
        let ok = unsafe { Shell_NotifyIconW(op, &nid) };
        if ok != 0 {
            guard.added = true;
        }
        TrayStatus {
            active: guard.added,
            tooltip: tooltip.to_string(),
        }
    }

    pub fn remove_tray_icon() {
        let mut guard = TRAY.lock().unwrap();
        if guard.added && guard.hwnd != 0 {
            let nid = NotifyIconDataW {
                cb_size: std::mem::size_of::<NotifyIconDataW>() as u32,
                hwnd: guard.hwnd as Hwnd,
                u_id: 1,
                u_flags: 0,
                u_callback_message: 0,
                h_icon: ptr::null_mut(),
                sz_tip: [0u16; 128],
                dw_state: 0,
                dw_state_mask: 0,
                sz_info: [0u16; 256],
                u_timeout_or_version: 0,
                sz_info_title: [0u16; 64],
                dw_info_flags: 0,
                guid_item: [0u8; 16],
                h_balloon_icon: ptr::null_mut(),
            };
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                let _ = DestroyWindow(guard.hwnd as Hwnd);
            }
        }
        guard.added = false;
        guard.hwnd = 0;
    }

    /// Applies Windows 11 DWM Light/Dark titlebar & Mica backdrop on the active window.
    pub fn apply_win11_dwm_theme(is_dark: bool) {
        let hwnd = unsafe { GetActiveWindow() };
        if hwnd.is_null() {
            return;
        }
        let dark_val: u32 = u32::from(is_dark);
        let mica_val: u32 = DWMSBT_MAINWINDOW;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark_val as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &mica_val as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::TrayStatus;

    pub fn ensure_tray_icon(tooltip: &str) -> TrayStatus {
        TrayStatus {
            active: false,
            tooltip: tooltip.to_string(),
        }
    }

    pub fn remove_tray_icon() {}

    pub fn apply_win11_dwm_theme(_is_dark: bool) {}
}

pub use imp::{apply_win11_dwm_theme, ensure_tray_icon, remove_tray_icon};
