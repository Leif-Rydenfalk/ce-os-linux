//! `ce-net-setup.exe` — 1-Click Native Windows 10/11 Mesh Joiner & USB-C `CEPAYLOAD` Installer.
//!
//! Double-click from a `CEPAYLOAD` USB-C stick OR run via `irm https://ce-net.com/win | iex`:
//! - Creates pure-Rust RFC 8410 Ed25519 identity (~/.ce-net/identity) — zero OpenSSL/Python needed.
//! - Registers this Windows PC in `ce://devices` without wiping Windows or requiring Administrator rights.
//! - Verifies SHA-256 checksums (fail-closed) when `SHA256SUMS` is present.
//! - Installs `ce-os-windows.exe`, registers `ce://` protocol in HKCU, creates shortcuts, and launches the app.

use ce_os_windows::setup::{default_install_dir, run_setup, SetupOptions};
use ce_os_windows::theme::ce_net_home;
use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

fn print_help() {
    println!(
        "ce-net-setup {} — Native 1-click Windows 10/11 ce-net mesh joiner (no OS wipe, no Admin)\n\n\
         USAGE:\n  \
           ce-net-setup [OPTIONS]\n\n\
         OPTIONS:\n  \
           --auto                 Non-interactive onboarding (used by https://ce-net.com/win)\n  \
           --offline              Skip WAN sync (queue ce://devices locally for USB/village joins)\n  \
           --payload-dir <DIR>    Explicit CEPAYLOAD directory containing binaries & SHA256SUMS\n  \
           --install-dir <DIR>    Install target directory (default: %LOCALAPPDATA%\\ce-os\\bin)\n  \
           --no-launch            Install & register without launching ce-os-windows.exe\n  \
           --no-shortcuts         Skip Start Menu / Desktop shortcut creation\n  \
           --json                 Print machine-readable JSON setup report\n  \
           --version              Print version and exit\n  \
           --help                 Show this help message",
        ce_os_windows::VERSION
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut offline = false;
    let mut no_launch = false;
    let mut no_shortcuts = false;
    let mut json_out = false;
    let mut payload_dir: Option<PathBuf> = None;
    let mut install_dir = default_install_dir();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--version" | "-V" => {
                println!("ce-net-setup {}", ce_os_windows::VERSION);
                return ExitCode::SUCCESS;
            }
            "--help" | "-h" => {
                print_help();
                return ExitCode::SUCCESS;
            }
            "--auto" => {}
            "--offline" => offline = true,
            "--no-launch" => no_launch = true,
            "--no-shortcuts" => no_shortcuts = true,
            "--json" => json_out = true,
            "--payload-dir" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    payload_dir = Some(PathBuf::from(v));
                } else {
                    eprintln!("ce-net-setup: --payload-dir requires a directory path");
                    return ExitCode::FAILURE;
                }
            }
            "--install-dir" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    install_dir = PathBuf::from(v);
                } else {
                    eprintln!("ce-net-setup: --install-dir requires a directory path");
                    return ExitCode::FAILURE;
                }
            }
            other => {
                eprintln!("ce-net-setup: unknown option '{other}' (use --help)");
                return ExitCode::FAILURE;
            }
        }
        i += 1;
    }

    let opts = SetupOptions {
        ce_home: ce_net_home(),
        install_dir,
        payload_dir,
        allow_network: !offline,
        register_protocol: true,
        create_shortcuts: !no_shortcuts,
        launch_app: !no_launch,
    };

    match run_setup(&opts) {
        Ok(report) => {
            if json_out {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".into())
                );
            } else {
                println!("ce-net: Windows onboarding complete (Windows untouched — zero OS wipe)");
                println!(
                    "  Node ID:       {} ({})",
                    report.node_id,
                    if report.identity_created_new {
                        "new Ed25519 key created"
                    } else {
                        "existing Ed25519 key loaded"
                    }
                );
                println!("  ce://devices:  {}", report.device_registration.status_note);
                println!("  Sandbox:       {}", report.sandbox_backend);
                println!("  Install dir:   {}", report.install_dir);
                if let Some(ref p) = report.app_binary_path {
                    println!("  Desktop app:   {p}");
                }
                if report.sha256_verified_files > 0 {
                    println!(
                        "  SHA-256 check: {} file(s) verified",
                        report.sha256_verified_files
                    );
                }
                if report.protocol_registered {
                    println!("  Protocol:      ce:// registered in HKCU (no Admin)");
                }
                if report.launched_app {
                    println!("  Launched:      ce-os-windows.exe");
                }
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("ce-net-setup FAILED: {e}");
            ExitCode::FAILURE
        }
    }
}
