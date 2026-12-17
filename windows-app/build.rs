use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/ce-os-windows.rc");
    println!("cargo:rerun-if-changed=assets/ce-os-windows.manifest");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    // Link native Win32 libraries needed for System Tray, DWM Fluent theme, and Job Objects.
    println!("cargo:rustc-link-lib=shell32");
    println!("cargo:rustc-link-lib=dwmapi");
    println!("cargo:rustc-link-lib=user32");
    println!("cargo:rustc-link-lib=kernel32");

    // Compile Win32 manifest + VERSIONINFO resource via mingw windres when available.
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let rc_path = PathBuf::from("assets/ce-os-windows.rc");
    let obj_path = out_dir.join("ce-os-windows-res.o");

    let windres = ["x86_64-w64-mingw32-windres", "windres"]
        .iter()
        .find(|bin| {
            Command::new(bin)
                .arg("--version")
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
        })
        .copied();

    if let Some(wr) = windres {
        let status = Command::new(wr)
            .args(["-I", "assets", "-i"])
            .arg(&rc_path)
            .args(["-O", "coff", "-o"])
            .arg(&obj_path)
            .status();
        if let Ok(st) = status {
            if st.success() {
                println!("cargo:rustc-link-arg={}", obj_path.display());
            }
        }
    }
}
