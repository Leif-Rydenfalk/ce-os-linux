//! [neon] author: neon
//! `ce-installer` CLI Entrypoint (`src/main.rs`).
//!
//! Supports both interactive terminal/framebuffer mode (`wizard`) and headless/automated
//! USB JSON provisioning (`plan`, `install`, `verify`), plus native 1280x720 preview
//! rendering (`render-previews`) and GRUB/Plymouth PNG sprite generation (`render-boot-assets`).

use anyhow::{anyhow, Context, Result};
use ce_installer::cap::SovereignIdentity;
use ce_installer::disk::{detect_system_disks, sample_lab_inventory};
use ce_installer::install::{
    execute_install, verify_bootability, ExecutionMode, InstallPlan, InstallRequest,
};
use ce_installer::preview::{render_all_previews, render_boot_assets};
use ce_installer::profile::{all_skins, DeviceRole};
use ce_installer::tui::run_interactive_wizard;
use std::env;
use std::fs;
use std::path::PathBuf;

fn print_usage() {
    println!(
        "ce-installer 0.1.0 [neon] — Native Pure-Rust ce-os Custom Installer\n\
         \n\
         USAGE:\n\
           ce-installer wizard [--dry-run] [--demo-disks] [--target-root <dir>] [--layer <squashfs>]...\n\
           ce-installer disks [--json] [--demo-disks]\n\
           ce-installer skins [--json]\n\
           ce-installer plan --config <request.json> --out <ce-install-plan.json> [--demo-disks]\n\
           ce-installer install --config <request.json> [--dry-run | --execute-live] --target-root <dir> [--demo-disks]\n\
           ce-installer verify --target-root <dir> [--json]\n\
           ce-installer render-previews --out <dir>\n\
           ce-installer render-boot-assets [--grub-dir <dir>] [--plymouth-dir <dir>]\n"
    );
}

fn next_arg(args: &[String], i: &mut usize, flag: &str) -> Result<String> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| anyhow!("missing value for {flag}"))
}

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_usage();
        return Ok(());
    }

    match args[0].as_str() {
        "disks" => {
            let mut json = false;
            let mut demo = false;
            for a in &args[1..] {
                match a.as_str() {
                    "--json" => json = true,
                    "--demo-disks" => demo = true,
                    other => return Err(anyhow!("unknown flag for disks: {other}")),
                }
            }
            let disks = if demo {
                sample_lab_inventory()
            } else {
                detect_system_disks()
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&disks)?);
            } else {
                for d in disks {
                    let status = if d.safe_target { "SAFE" } else { "PROTECTED" };
                    println!(
                        "{:<10} {:<14} {:<10} {:<6} {} (consent={})",
                        status,
                        d.device.path,
                        d.size_gb,
                        d.device.transport.label(),
                        d.device.model,
                        d.consent_token
                    );
                }
            }
        }

        "skins" => {
            let json = args.iter().any(|a| a == "--json");
            let skins = all_skins();
            if json {
                let payload = serde_json::json!({
                    "skins": skins,
                    "roles": DeviceRole::ALL.iter().map(|r| serde_json::json!({
                        "id": r.id(),
                        "label": r.label(),
                        "description": r.description(),
                    })).collect::<Vec<_>>()
                });
                println!("{}", serde_json::to_string_pretty(&payload)?);
            } else {
                for s in skins {
                    println!(
                        "{:<15} {:<36} [{} | {} | accent={}]",
                        s.id, s.edition, s.compositor, s.chrome_style, s.accent_primary
                    );
                }
            }
        }

        "plan" => {
            let mut config_path: Option<PathBuf> = None;
            let mut out_path: Option<PathBuf> = None;
            let mut demo = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--config" => config_path = Some(PathBuf::from(next_arg(&args, &mut i, "--config")?)),
                    "--out" => out_path = Some(PathBuf::from(next_arg(&args, &mut i, "--out")?)),
                    "--demo-disks" => demo = true,
                    other => return Err(anyhow!("unknown flag for plan: {other}")),
                }
                i += 1;
            }
            let cfg_p = config_path.ok_or_else(|| anyhow!("--config is required"))?;
            let out_p = out_path.ok_or_else(|| anyhow!("--out is required"))?;
            let raw = fs::read_to_string(&cfg_p)
                .with_context(|| format!("failed to read {}", cfg_p.display()))?;
            let req: InstallRequest = serde_json::from_str(&raw)?;
            let inv = if demo {
                sample_lab_inventory()
            } else {
                detect_system_disks()
            };
            let identity = SovereignIdentity::generate();
            let plan = InstallPlan::build_signed(&req, &inv, &identity, None)?;
            fs::write(&out_p, serde_json::to_string_pretty(&plan)?)?;
            println!(
                "[neon] Wrote signed ce-install-plan.json -> {} (node={}, sha256={})",
                out_p.display(),
                plan.sovereign_identity.node_id,
                plan.plan_digest_sha256
            );
        }

        "install" => {
            let mut config_path: Option<PathBuf> = None;
            let mut target_root: Option<PathBuf> = None;
            let mut mode = ExecutionMode::DryRun;
            let mut demo = false;
            let mut json = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--config" => config_path = Some(PathBuf::from(next_arg(&args, &mut i, "--config")?)),
                    "--target-root" => target_root = Some(PathBuf::from(next_arg(&args, &mut i, "--target-root")?)),
                    "--dry-run" => mode = ExecutionMode::DryRun,
                    "--execute-live" => mode = ExecutionMode::Live,
                    "--demo-disks" => demo = true,
                    "--json" => json = true,
                    other => return Err(anyhow!("unknown flag for install: {other}")),
                }
                i += 1;
            }
            let cfg_p = config_path.ok_or_else(|| anyhow!("--config is required"))?;
            let root = target_root.ok_or_else(|| anyhow!("--target-root is required"))?;
            let raw = fs::read_to_string(&cfg_p)?;
            let req: InstallRequest = serde_json::from_str(&raw)?;
            let inv = if demo {
                sample_lab_inventory()
            } else {
                detect_system_disks()
            };
            let identity = SovereignIdentity::generate();
            let plan = InstallPlan::build_signed(&req, &inv, &identity, None)?;
            let report = execute_install(&plan, &identity, mode, &root, None)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "[neon] ce-installer {} succeeded -> {} (bootable={}, checks={}/{})",
                    report.mode,
                    report.target_root.display(),
                    report.bootability.bootable,
                    report.bootability.checks.iter().filter(|c| c.passed).count(),
                    report.bootability.checks.len()
                );
            }
        }

        "verify" => {
            let mut target_root: Option<PathBuf> = None;
            let mut json = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--target-root" => target_root = Some(PathBuf::from(next_arg(&args, &mut i, "--target-root")?)),
                    "--json" => json = true,
                    other => return Err(anyhow!("unknown flag for verify: {other}")),
                }
                i += 1;
            }
            let root = target_root.ok_or_else(|| anyhow!("--target-root is required"))?;
            let report = verify_bootability(&root)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                for c in &report.checks {
                    let tag = if c.passed { "OK" } else { "FAIL" };
                    println!("[{tag}] {:<44} ({}) — {}", c.item, c.path, c.detail);
                }
            }
            if !report.bootable {
                return Err(anyhow!("bootability verification failed"));
            }
        }

        "wizard" => {
            let mut mode = ExecutionMode::DryRun;
            let mut target_root = PathBuf::from("/mnt/ceos");
            let mut demo = false;
            let mut layers = Vec::new();
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--dry-run" => mode = ExecutionMode::DryRun,
                    "--execute-live" => mode = ExecutionMode::Live,
                    "--demo-disks" => demo = true,
                    "--target-root" => target_root = PathBuf::from(next_arg(&args, &mut i, "--target-root")?),
                    "--layer" => layers.push(PathBuf::from(next_arg(&args, &mut i, "--layer")?)),
                    other => return Err(anyhow!("unknown flag for wizard: {other}")),
                }
                i += 1;
            }
            run_interactive_wizard(mode, &target_root, &layers, demo)?;
        }

        "render-previews" => {
            let mut out_dir = PathBuf::from("previews");
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--out" => out_dir = PathBuf::from(next_arg(&args, &mut i, "--out")?),
                    other => return Err(anyhow!("unknown flag for render-previews: {other}")),
                }
                i += 1;
            }
            let files = render_all_previews(&out_dir)?;
            for p in files {
                println!("[neon] Rendered 1280x720 preview -> {}", p.display());
            }
        }

        "render-boot-assets" => {
            let mut grub_dir: Option<PathBuf> = None;
            let mut plymouth_dir: Option<PathBuf> = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--grub-dir" => grub_dir = Some(PathBuf::from(next_arg(&args, &mut i, "--grub-dir")?)),
                    "--plymouth-dir" => plymouth_dir = Some(PathBuf::from(next_arg(&args, &mut i, "--plymouth-dir")?)),
                    other => return Err(anyhow!("unknown flag for render-boot-assets: {other}")),
                }
                i += 1;
            }
            let files = render_boot_assets(grub_dir.as_deref(), plymouth_dir.as_deref())?;
            println!("[neon] Rendered {} boot PNG asset(s)", files.len());
            for f in files {
                println!("  -> {}", f.display());
            }
        }

        other => {
            print_usage();
            return Err(anyhow!("unknown subcommand '{other}'"));
        }
    }

    Ok(())
}
