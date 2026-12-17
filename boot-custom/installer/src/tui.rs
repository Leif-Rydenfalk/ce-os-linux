//! [neon] author: neon
//! Interactive 4-Step Terminal / Framebuffer Wizard for `ce-installer` (`src/tui.rs`).
//!
//! Runs directly on Linux KMS framebuffer consoles (`fbcon`/TTY1), serial consoles,
//! or SSH terminals with zero Qt/GTK/Calamares bloat.

use crate::cap::SovereignIdentity;
use crate::disk::{detect_system_disks, sample_lab_inventory, EvaluatedDisk, FirmwareMode};
use crate::install::{
    execute_install, sha256_file, ExecutionMode, InstallPlan, InstallRequest, SquashFsLayer,
};
use crate::network::{
    build_server_profile, sanitize_dns_label, BuilderKitConfig, OwnerCeilings, WifiConfig,
};
use crate::profile::{all_skins, DeviceRole};
use anyhow::{anyhow, Result};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

const CYAN: &str = "\x1b[38;2;245;165;36m";
const GREEN: &str = "\x1b[38;2;155;209;107m";
const AMBER: &str = "\x1b[38;2;245;165;36m";
const RED: &str = "\x1b[38;2;239;68;68m";
const MUTED: &str = "\x1b[38;2;138;143;135m";
const BOLD: &str = "\x1b[1m";
const RESET: &str = "\x1b[0m";

fn print_header(step: u8, title: &str) {
    println!("\n{AMBER}{BOLD}══════════════════════════════════════════════════════════════════════════{RESET}");
    println!("{AMBER}{BOLD}  ce-os installer (ce-net)   ·   Step {step}/4: {title}{RESET}");
    println!("{AMBER}{BOLD}══════════════════════════════════════════════════════════════════════════{RESET}");
}

fn prompt_line<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    label: &str,
    default: &str,
) -> Result<String> {
    if default.is_empty() {
        write!(writer, "{BOLD}{label}{RESET}: ")?;
    } else {
        write!(writer, "{BOLD}{label}{RESET} {MUTED}[{default}]{RESET}: ")?;
    }
    writer.flush()?;
    let mut buf = String::new();
    reader.read_line(&mut buf)?;
    let trimmed = buf.trim();
    if trimmed.is_empty() {
        Ok(default.to_string())
    } else {
        Ok(trimmed.to_string())
    }
}

fn prompt_bool<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    label: &str,
    default: bool,
) -> Result<bool> {
    let hint = if default { "Y/n" } else { "y/N" };
    let ans = prompt_line(reader, writer, &format!("{label} ({hint})"), "")?;
    if ans.is_empty() {
        return Ok(default);
    }
    Ok(matches!(
        ans.to_ascii_lowercase().as_str(),
        "y" | "yes" | "1" | "true"
    ))
}

/// Run the interactive 4-step installer wizard (supports `--dry-run --target-root <dir>`).
pub fn run_interactive_wizard(
    mode: ExecutionMode,
    target_root: &Path,
    squashfs_layer_paths: &[PathBuf],
    use_demo_disks: bool,
) -> Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();

    // STEP 1 — Welcome & Safety Disk Picker
    print_header(1, "Welcome & Safety Disk Picker");
    let inventory: Vec<EvaluatedDisk> = if use_demo_disks {
        sample_lab_inventory()
    } else {
        detect_system_disks()
    };

    if inventory.is_empty() {
        return Err(anyhow!("no block devices detected"));
    }

    for (idx, disk) in inventory.iter().enumerate() {
        if disk.safe_target {
            writeln!(
                writer,
                "  {GREEN}[{idx}] SAFE     {:<14} {:<10} {:<6} {}{RESET}",
                disk.device.path,
                disk.size_gb,
                disk.device.transport.label(),
                disk.device.model
            )?;
        } else {
            let reasons = disk
                .protections
                .iter()
                .map(|p| p.summary())
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(
                writer,
                "  {AMBER}[{idx}] LOCKED   {:<14} {:<10} {:<6} {} ({reasons}){RESET}",
                disk.device.path,
                disk.size_gb,
                disk.device.transport.label(),
                disk.device.model
            )?;
        }
    }

    let first_safe = inventory
        .iter()
        .find(|d| d.safe_target)
        .ok_or_else(|| anyhow!("no safe installable internal disk found (USB/mounted disks are protected)"))?;

    let chosen_disk_path = prompt_line(
        &mut reader,
        &mut writer,
        "Select target disk path",
        &first_safe.device.path,
    )?;
    let chosen_disk = inventory
        .iter()
        .find(|d| d.device.path == chosen_disk_path)
        .ok_or_else(|| anyhow!("disk '{chosen_disk_path}' not found"))?;
    if !chosen_disk.safe_target {
        return Err(anyhow!(
            "{RED}REFUSED: {} is protected (boot/USB/mounted media){RESET}",
            chosen_disk.device.path
        ));
    }
    writeln!(
        writer,
        "{AMBER}Type '{}' to confirm partitioning {}{RESET}",
        chosen_disk.consent_token, chosen_disk.device.path
    )?;
    let consent = prompt_line(&mut reader, &mut writer, "Erase consent token", "")?;

    // STEP 2 — Community OS Skin & Device Role Picker
    print_header(2, "Community OS Skin & Device Role");
    let skins = all_skins();
    for (idx, s) in skins.iter().enumerate() {
        writeln!(
            writer,
            "  {CYAN}[{idx}] {:<15}{RESET} {:<36} {MUTED}({} / {}){RESET}",
            s.id, s.edition, s.compositor, s.chrome_style
        )?;
    }
    let skin_id = prompt_line(&mut reader, &mut writer, "Choose OS skin id", "foreman-observatory")?;

    writeln!(writer, "\n  Device Roles:")?;
    for (idx, role) in DeviceRole::ALL.iter().enumerate() {
        writeln!(
            writer,
            "  {CYAN}[{idx}] {:<24}{RESET} {MUTED}{}{RESET}",
            role.id(),
            role.description()
        )?;
    }
    let role_str = prompt_line(
        &mut reader,
        &mut writer,
        "Choose device role",
        "shop-school-cluster",
    )?;
    let role = DeviceRole::parse(&role_str)?;
    let username = prompt_line(&mut reader, &mut writer, "Primary OS username", "ce-os")?;

    // STEP 3 — Wi-Fi, Sovereign Mesh Identity, Ceilings & Builder Kit
    print_header(3, "Wi-Fi, Mesh Name & Preinstalled Builder Kit");
    let mesh_name = prompt_line(
        &mut reader,
        &mut writer,
        "Sovereign mesh device/cluster name",
        "tech-shop-node",
    )?;
    let ssid = prompt_line(
        &mut reader,
        &mut writer,
        "Wi-Fi SSID (leave blank to skip)",
        "",
    )?;
    let wifi = if ssid.is_empty() {
        None
    } else {
        let psk = prompt_line(&mut reader, &mut writer, "Wi-Fi WPA2/3 passphrase", "")?;
        let metered = prompt_bool(&mut reader, &mut writer, "Is this Wi-Fi metered?", false)?;
        Some(WifiConfig {
            ssid,
            psk,
            hidden: false,
            metered,
        })
    };

    let ac_only = prompt_bool(
        &mut reader,
        &mut writer,
        "Owner ceiling: share mesh compute on AC power ONLY?",
        true,
    )?;
    let non_metered = prompt_bool(
        &mut reader,
        &mut writer,
        "Owner ceiling: non-metered Wi-Fi ONLY?",
        true,
    )?;
    let pause_toggle = prompt_bool(
        &mut reader,
        &mut writer,
        "Owner ceiling: enable instant pause hotkey (Super+Shift+P)?",
        true,
    )?;
    let builder_enabled = prompt_bool(
        &mut reader,
        &mut writer,
        "Install Preinstalled Builder Kit (VSCodium + AI Copilot + Swarms + ce-publish *.ce-net.com)?",
        role.enables_wayland_desktop(),
    )?;

    let builder_kit = if builder_enabled {
        BuilderKitConfig::enabled_for(&mesh_name)
    } else {
        BuilderKitConfig::disabled()
    };

    // STEP 4 — Plan, SHA-256 Verification & Execution
    print_header(4, "Signed Manifest, SHA-256 Verification & Execution");
    let mut layers = Vec::new();
    for p in squashfs_layer_paths {
        let (sha, size) = sha256_file(p)?;
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "layer.squashfs".to_string());
        // A checksum made from the file itself proves nothing: only one that came with the layer can.
        let expected = match published_sha256(p) {
            Some(want) => want,
            None => {
                writeln!(writer, "  {name}: NOT CHECKED, no {name}.sha256 came with it")?;
                sha
            }
        };
        layers.push(SquashFsLayer {
            name,
            path: p.clone(),
            expected_sha256: expected,
            size_bytes: size,
        });
    }

    let req = InstallRequest {
        target_disk: chosen_disk.device.path.clone(),
        consent_token: consent,
        firmware: FirmwareMode::detect(),
        skin_id,
        role,
        username,
        mesh_name: sanitize_dns_label(&mesh_name),
        wifi,
        ceilings: OwnerCeilings {
            ac_power_only: ac_only,
            non_metered_wifi_only: non_metered,
            instant_pause_toggle: pause_toggle,
            ..OwnerCeilings::default()
        },
        builder_kit,
        squashfs_layers: layers,
        owner_org_pk_hex: None,
        build_server: build_server_profile(""),
    };

    let identity = SovereignIdentity::generate();
    let plan = InstallPlan::build_signed(&req, &inventory, &identity, None)?;
    writeln!(
        writer,
        "  {GREEN}Sovereign Node ID:{RESET} {}",
        identity.node_id
    )?;
    writeln!(
        writer,
        "  {GREEN}Plan SHA-256:     {RESET} {}",
        plan.plan_digest_sha256
    )?;

    let report = execute_install(&plan, &identity, mode, target_root, None)?;
    for s in &report.steps {
        writeln!(writer, "  {GREEN}[{}]{RESET} {}: {}", s.status, s.step, s.detail)?;
    }
    writeln!(
        writer,
        "\n{GREEN}{BOLD}Install complete! Bootable={} ({}/{} checks passed). Manifest: {}{RESET}",
        report.bootability.bootable,
        report.bootability.checks.iter().filter(|c| c.passed).count(),
        report.bootability.checks.len(),
        report.plan_path.display()
    )?;
    Ok(())
}

/// The checksum published beside a layer (`<layer>.sha256`, as `sha256sum` writes it), if there is one.
fn published_sha256(layer: &std::path::Path) -> Option<String> {
    let mut side = layer.as_os_str().to_owned();
    side.push(".sha256");
    let text = std::fs::read_to_string(side).ok()?;
    // an empty or damaged file still counts as published, so the install stops instead of skipping the check
    Some(text.split_whitespace().next().unwrap_or("unreadable").to_ascii_lowercase())
}
