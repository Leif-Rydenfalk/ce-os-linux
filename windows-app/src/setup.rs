//! 1-Click Windows Setup & Mesh Joiner engine (`ce-net-setup.exe` + `join-windows.ps1` companion).
//!
//! Works both online (`irm https://ce-net.com/win | iex`) AND offline directly from a
//! `CEPAYLOAD` USB-C stick (double-clicking `CE-Net-Setup.exe`) without Administrator rights
//! and WITHOUT wiping Windows!
//!
//! Actions performed cleanly & idempotently:
//! 1. Detect sibling/USB `CEPAYLOAD` directory (optional `ce-wifi.conf`, `ce-mesh.conf`, `SHA256SUMS`).
//! 2. Verify SHA-256 of staged binaries if `SHA256SUMS` is present (fail-closed on tamper).
//! 3. Create or load RFC 8410 Ed25519 identity (`~/.ce-net/identity/{node.key,node.pub,node-id}`).
//! 4. Register this Windows PC in `ce://devices` (`~/.ce-net/devices/self.json` + signed remote sync).
//! 5. Install `ce-os-windows.exe` + `ce-net-setup.exe` into user-writable `%LOCALAPPDATA%\ce-os\bin`.
//! 6. Register `ce://` URI scheme in `HKCU\Software\Classes\ce` (no UAC / no Admin).
//! 7. Create Start Menu / Desktop shortcuts and optionally launch `ce-os-windows.exe`.

use crate::devices::{probe_local_device, register_device, DeviceRegistrationReceipt};
use crate::identity::{refuse_symlink_path, write_file_atomic, NodeIdentity};
use crate::sandbox::{probe_capabilities, SandboxPolicy, ThrottleLevel};
use crate::telemetry::{sample_battery, sample_memory_mb};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug)]
pub struct SetupOptions {
    pub ce_home: PathBuf,
    pub install_dir: PathBuf,
    pub payload_dir: Option<PathBuf>,
    pub allow_network: bool,
    pub register_protocol: bool,
    pub create_shortcuts: bool,
    pub launch_app: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetupReport {
    pub node_id: String,
    pub public_key_hex: String,
    pub identity_created_new: bool,
    pub payload_dir_used: Option<String>,
    pub imported_configs: Vec<String>,
    pub sha256_verified_files: usize,
    pub install_dir: String,
    pub app_binary_path: Option<String>,
    pub device_registration: DeviceRegistrationReceipt,
    pub protocol_registered: bool,
    pub shortcuts_created: bool,
    pub launched_app: bool,
    pub sandbox_backend: String,
}

pub fn default_install_dir() -> PathBuf {
    if let Ok(d) = std::env::var("CE_OS_WIN_INSTALL_DIR") {
        if !d.trim().is_empty() {
            return PathBuf::from(d);
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            if !local.trim().is_empty() {
                return PathBuf::from(local).join("ce-os").join("bin");
            }
        }
    }
    crate::theme::home_dir().join(".local").join("bin")
}

/// Auto-detects a `CEPAYLOAD` USB-C directory or sibling folder next to the setup binary.
/// Prioritizes `<dir>/windows/` whenever `windows/ce-os-windows.exe` exists so double-clicking
/// `CE-Net-Setup.exe` at a CEPAYLOAD USB root finds both `windows/ce-os-windows.exe` and `SHA256SUMS`.
pub fn detect_cepayload_dir_from(explicit: Option<&Path>, exe_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        let win_sub = p.join("windows");
        if win_sub.join("ce-os-windows.exe").is_file() {
            return Some(win_sub);
        }
        if p.is_dir() {
            return Some(p.to_path_buf());
        }
    }
    if let Some(dir) = exe_dir {
        let win_sub = dir.join("windows");
        if win_sub.join("ce-os-windows.exe").is_file() {
            return Some(win_sub);
        }
        if dir.join("ce-os-windows.exe").is_file()
            || dir.join("SHA256SUMS").is_file()
            || dir.join("ce-mesh.conf").is_file()
            || dir.join("ce-wifi.conf").is_file()
        {
            return Some(dir.to_path_buf());
        }
    }
    #[cfg(target_os = "windows")]
    {
        for letter in 'D'..='Z' {
            let root = PathBuf::from(format!("{letter}:\\"));
            let win_sub = root.join("windows");
            if win_sub.join("ce-os-windows.exe").is_file() {
                return Some(win_sub);
            }
            if root.join("ce-os-windows.exe").is_file() || root.join("ce-mesh.conf").is_file() {
                return Some(root);
            }
        }
    }
    None
}

pub fn detect_cepayload_dir(explicit: Option<&Path>) -> Option<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    detect_cepayload_dir_from(explicit, exe_dir.as_deref())
}

/// Parses a standard `SHA256SUMS` file (`<64-hex>  <filename>`).
pub fn parse_sha256sums(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        if let (Some(hash), Some(name)) = (parts.next(), parts.next()) {
            let clean_hash = hash.to_ascii_lowercase();
            if clean_hash.len() == 64 && clean_hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                let clean_name = name.trim_start_matches('*').trim_start_matches("./");
                map.insert(clean_name.to_string(), clean_hash);
            }
        }
    }
    map
}

pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| format!("read {} for sha256: {e}", path.display()))?;
    Ok(hex::encode(Sha256::digest(&bytes)))
}

/// Verifies every file listed in `dir/SHA256SUMS` AND fails closed whenever any executable
/// staged in `dir` (`ce-os-windows.exe`, `ce-net-setup.exe`) lacks a verified entry in `SHA256SUMS`.
pub fn verify_payload_sha256sums(dir: &Path) -> Result<usize, String> {
    let sums_path = dir.join("SHA256SUMS");
    let present_exes: Vec<&str> = ["ce-os-windows.exe", "ce-net-setup.exe"]
        .into_iter()
        .filter(|name| dir.join(name).is_file())
        .collect();

    if !sums_path.is_file() {
        if !present_exes.is_empty() {
            return Err(format!(
                "SHA-256 verification FAILED (fail-closed): missing SHA256SUMS alongside {}",
                present_exes.join(", ")
            ));
        }
        return Ok(0);
    }

    refuse_symlink_path(&sums_path)?;
    let raw = fs::read_to_string(&sums_path).map_err(|e| format!("read SHA256SUMS: {e}"))?;
    let expected = parse_sha256sums(&raw);

    // Every staged executable in payload dir MUST be explicitly covered by SHA256SUMS.
    for exe in &present_exes {
        if !expected.contains_key(*exe) {
            return Err(format!(
                "SHA-256 verification FAILED (fail-closed): {exe} is missing from SHA256SUMS"
            ));
        }
    }

    let mut verified = 0usize;
    for (filename, exp_hash) in expected {
        if filename.contains("..") || filename.contains('/') || filename.contains('\\') {
            return Err(format!("Unsafe filename in SHA256SUMS rejected: {filename}"));
        }
        let target = dir.join(&filename);
        if target.is_file() {
            refuse_symlink_path(&target)?;
            let actual = sha256_file_hex(&target)?;
            if actual != exp_hash {
                return Err(format!(
                    "SHA-256 verification FAILED for {filename}: expected {exp_hash}, got {actual}"
                ));
            }
            verified += 1;
        }
    }
    Ok(verified)
}

/// Runs the complete, non-destructive Windows ce-net onboarding pipeline.
pub fn run_setup(opts: &SetupOptions) -> Result<SetupReport, String> {
    refuse_symlink_path(&opts.ce_home)?;
    refuse_symlink_path(&opts.install_dir)?;
    fs::create_dir_all(&opts.ce_home).map_err(|e| format!("create ce_home: {e}"))?;
    fs::create_dir_all(&opts.install_dir).map_err(|e| format!("create install_dir: {e}"))?;

    let payload = detect_cepayload_dir(opts.payload_dir.as_deref());
    let mut sha256_verified_files = 0usize;
    let mut imported_configs = Vec::new();

    if let Some(ref pdir) = payload {
        sha256_verified_files = verify_payload_sha256sums(pdir)?;
        // Search both pdir and its parent (CEPAYLOAD root when pdir is CEPAYLOAD/windows) for configs.
        let mut cfg_dirs = vec![pdir.clone()];
        if pdir.file_name().and_then(|s| s.to_str()).map(|s| s.eq_ignore_ascii_case("windows")).unwrap_or(false) {
            if let Some(par) = pdir.parent() {
                cfg_dirs.push(par.to_path_buf());
            }
        }
        for cfg_name in ["ce-wifi.conf", "ce-mesh.conf"] {
            for search_dir in &cfg_dirs {
                let src = search_dir.join(cfg_name);
                if src.is_file() {
                    refuse_symlink_path(&src)?;
                    let data = fs::read(&src).map_err(|e| format!("read {cfg_name}: {e}"))?;
                    let dst = opts.ce_home.join(cfg_name);
                    write_file_atomic(&dst, &data, cfg_name == "ce-wifi.conf")?;
                    imported_configs.push(cfg_name.to_string());
                    break;
                }
            }
        }
    }

    // 1. Ensure pure-Rust Ed25519 identity
    let ident = NodeIdentity::ensure_in(&opts.ce_home)?;

    // 2. Copy ce-os-windows.exe into user install_dir if found in payload
    let mut app_binary_path: Option<PathBuf> = None;
    let dst_app = opts.install_dir.join("ce-os-windows.exe");
    if let Some(ref pdir) = payload {
        let src_app = pdir.join("ce-os-windows.exe");
        if src_app.is_file() && src_app != dst_app {
            refuse_symlink_path(&src_app)?;
            refuse_symlink_path(&dst_app)?;
            let bytes = fs::read(&src_app).map_err(|e| format!("read ce-os-windows.exe: {e}"))?;
            write_file_atomic(&dst_app, &bytes, false)?;
            app_binary_path = Some(dst_app.clone());
        } else if src_app.is_file() {
            app_binary_path = Some(src_app);
        }
    }
    if app_binary_path.is_none() && dst_app.is_file() {
        app_binary_path = Some(dst_app.clone());
    }

    // 3. Probe local hardware + register in ce://devices
    let (_used_mb, total_mb) = sample_memory_mb();
    let battery = sample_battery();
    let dev = probe_local_device(&ident, total_mb, battery);
    let device_registration = register_device(&opts.ce_home, &ident, dev, opts.allow_network)?;

    // 4. Write safe default sandbox policy (50% Balanced Earn, default-deny egress) if none exists
    let caps = probe_capabilities();
    if SandboxPolicy::load_in(&opts.ce_home).is_none() {
        let pol = SandboxPolicy::compute(caps.recommended, ThrottleLevel::Balanced50, total_mb);
        pol.save_in(&opts.ce_home)?;
    }

    // 5. Register HKCU `ce://` protocol handler (Windows only, zero Admin)
    let mut protocol_registered = false;
    if opts.register_protocol {
        if let Some(ref app_bin) = app_binary_path {
            protocol_registered = register_hkcu_ce_protocol(app_bin);
        }
    }

    // 6. Create Start Menu / Desktop shortcuts (Windows only)
    let mut shortcuts_created = false;
    if opts.create_shortcuts {
        if let Some(ref app_bin) = app_binary_path {
            shortcuts_created = create_windows_shortcuts(app_bin);
        }
    }

    // 7. Launch native ce-os-windows.exe cleanly if requested
    let mut launched_app = false;
    if opts.launch_app {
        if let Some(ref app_bin) = app_binary_path {
            launched_app = Command::new(app_bin).spawn().is_ok();
        }
    }

    Ok(SetupReport {
        node_id: ident.node_id,
        public_key_hex: ident.public_key_hex,
        identity_created_new: ident.created_new,
        payload_dir_used: payload.map(|p| p.to_string_lossy().to_string()),
        imported_configs,
        sha256_verified_files,
        install_dir: opts.install_dir.to_string_lossy().to_string(),
        app_binary_path: app_binary_path.map(|p| p.to_string_lossy().to_string()),
        device_registration,
        protocol_registered,
        shortcuts_created,
        launched_app,
        sandbox_backend: caps.recommended.label().into(),
    })
}

#[cfg(target_os = "windows")]
fn register_hkcu_ce_protocol(app_bin: &Path) -> bool {
    let exe_str = app_bin.to_string_lossy();
    let cmd_val = format!("\"{exe_str}\" --uri \"%1\"");
    let ok1 = Command::new("reg")
        .args(["add", r"HKCU\Software\Classes\ce", "/ve", "/d", "URL:ce-net Protocol", "/f"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    let ok2 = Command::new("reg")
        .args(["add", r"HKCU\Software\Classes\ce", "/v", "URL Protocol", "/d", "", "/f"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    let ok3 = Command::new("reg")
        .args([
            "add",
            r"HKCU\Software\Classes\ce\shell\open\command",
            "/ve",
            "/d",
            &cmd_val,
            "/f",
        ])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    ok1 && ok2 && ok3
}

#[cfg(not(target_os = "windows"))]
fn register_hkcu_ce_protocol(_app_bin: &Path) -> bool {
    false
}

#[cfg(target_os = "windows")]
fn create_windows_shortcuts(app_bin: &Path) -> bool {
    let exe = app_bin.to_string_lossy().replace('\'', "''");
    let ps = format!(
        "$ws = New-Object -ComObject WScript.Shell; \
         $dirs = @(\
           (Join-Path $env:APPDATA 'Microsoft\\Windows\\Start Menu\\Programs'), \
           [Environment]::GetFolderPath('Desktop')\
         ); \
         foreach ($d in $dirs) {{ \
           if (Test-Path $d) {{ \
             $lnk = $ws.CreateShortcut((Join-Path $d 'ce-os.lnk')); \
             $lnk.TargetPath = '{exe}'; \
             $lnk.Description = 'ce-os for Windows (ce-net)'; \
             $lnk.Save(); \
           }} \
         }}"
    );
    Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(not(target_os = "windows"))]
fn create_windows_shortcuts(_app_bin: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_cepayload_setup_verifies_sha256_imports_configs_and_registers_device() {
        let root = std::env::temp_dir().join(format!("ce-win-setup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let payload = root.join("CEPAYLOAD");
        let ce_home = root.join("home/.ce-net");
        let install_dir = root.join("install");
        fs::create_dir_all(&payload).unwrap();

        let fake_exe = b"MZ-test-ce-os-windows-binary";
        fs::write(payload.join("ce-os-windows.exe"), fake_exe).unwrap();
        let hash = hex::encode(Sha256::digest(fake_exe));
        fs::write(payload.join("SHA256SUMS"), format!("{hash}  ce-os-windows.exe\n")).unwrap();
        fs::write(payload.join("ce-mesh.conf"), "MESH_SEED=nairobi-1\n").unwrap();

        let report = run_setup(&SetupOptions {
            ce_home: ce_home.clone(),
            install_dir: install_dir.clone(),
            payload_dir: Some(payload.clone()),
            allow_network: false,
            register_protocol: false,
            create_shortcuts: false,
            launch_app: false,
        })
        .expect("setup succeeds");

        assert!(report.identity_created_new);
        assert_eq!(report.sha256_verified_files, 1);
        assert!(report.imported_configs.contains(&"ce-mesh.conf".to_string()));
        assert!(install_dir.join("ce-os-windows.exe").is_file());
        assert!(ce_home.join("devices/self.json").is_file());
        assert!(ce_home.join("sandbox/policy.json").is_file());

        // Tampered binary must fail closed!
        fs::write(payload.join("ce-os-windows.exe"), b"MZ-tampered").unwrap();
        let err = run_setup(&SetupOptions {
            ce_home: ce_home.clone(),
            install_dir: install_dir.clone(),
            payload_dir: Some(payload.clone()),
            allow_network: false,
            register_protocol: false,
            create_shortcuts: false,
            launch_app: false,
        })
        .unwrap_err();
        assert!(err.contains("SHA-256 verification FAILED"));

        // Omitting ce-os-windows.exe from SHA256SUMS must fail closed!
        fs::write(payload.join("SHA256SUMS"), format!("{hash}  other.bin\n")).unwrap();
        let err_omit = run_setup(&SetupOptions {
            ce_home: ce_home.clone(),
            install_dir: install_dir.clone(),
            payload_dir: Some(payload.clone()),
            allow_network: false,
            register_protocol: false,
            create_shortcuts: false,
            launch_app: false,
        })
        .unwrap_err();
        assert!(err_omit.contains("missing from SHA256SUMS"));

        // Deleting SHA256SUMS alongside ce-os-windows.exe must fail closed!
        fs::remove_file(payload.join("SHA256SUMS")).unwrap();
        let err_missing = run_setup(&SetupOptions {
            ce_home: ce_home.clone(),
            install_dir: install_dir.clone(),
            payload_dir: Some(payload.clone()),
            allow_network: false,
            register_protocol: false,
            create_shortcuts: false,
            launch_app: false,
        })
        .unwrap_err();
        assert!(err_missing.contains("missing SHA256SUMS"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn usb_root_cepayload_layout_discovers_windows_subdir_and_root_configs() {
        let root = std::env::temp_dir().join(format!("ce-win-usbroot-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let usb = root.join("CEPAYLOAD");
        let usb_win = usb.join("windows");
        let ce_home = root.join("home/.ce-net");
        let install_dir = root.join("install");
        fs::create_dir_all(&usb_win).unwrap();

        // Exact stage-cepayload-win.sh layout: CE-Net-Setup.exe + ce-mesh.conf at USB root,
        // ce-os-windows.exe + SHA256SUMS inside CEPAYLOAD/windows/
        let app_bytes = b"MZ-real-app";
        fs::write(usb_win.join("ce-os-windows.exe"), app_bytes).unwrap();
        let hash = hex::encode(Sha256::digest(app_bytes));
        fs::write(usb_win.join("SHA256SUMS"), format!("{hash}  ce-os-windows.exe\n")).unwrap();
        fs::write(usb.join("ce-mesh.conf"), "MESH_SEED=nairobi-usb\n").unwrap();

        // Detect from USB root (simulating double-click on CEPAYLOAD/CE-Net-Setup.exe)
        let detected = detect_cepayload_dir_from(None, Some(&usb)).expect("detect windows subdir");
        assert_eq!(detected, usb_win);

        // Also detect when explicit --payload-dir points to USB root
        let report = run_setup(&SetupOptions {
            ce_home: ce_home.clone(),
            install_dir: install_dir.clone(),
            payload_dir: Some(usb.clone()),
            allow_network: false,
            register_protocol: false,
            create_shortcuts: false,
            launch_app: false,
        })
        .expect("usb root setup succeeds");

        assert_eq!(report.sha256_verified_files, 1);
        assert!(report.imported_configs.contains(&"ce-mesh.conf".to_string()));
        assert!(install_dir.join("ce-os-windows.exe").is_file());

        let _ = fs::remove_dir_all(&root);
    }
}
