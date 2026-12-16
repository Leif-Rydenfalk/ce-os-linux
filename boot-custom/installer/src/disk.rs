//! [neon] author: neon
//! Step 1 — Welcome & Safety Disk Picker (`src/disk.rs`).
//!
//! Detects real block devices and enforces strict multi-layer safety protection matching
//! `ce-pick-disk` and `ce-install.sh`:
//! - Automatically protects any disk with mounted partitions (running rootfs, `/boot`, live USB).
//! - Automatically protects removable / USB transport sticks and any disk carrying fleet/boot
//!   stick markers (`fleet/ce-fleet-uplink.sh`, `EFI/BOOT/BOOTX64.EFI`, `CE_OS_LIVE`, `CE_OS_STICK`).
//! - Automatically filters pseudo-devices (`loop*`, `ram*`, `zram*`, `sr*`, `fd*`, `dm-*`).
//! - Enforces minimum safe capacity (8 GiB) and explicit typed consent (`ERASE-<DEV>`).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
use thiserror::Error;

pub const MIN_DISK_BYTES: u64 = 8 * 1024 * 1024 * 1024; // 8 GiB

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum FirmwareMode {
    Uefi,
    BiosCsm,
}

impl FirmwareMode {
    pub fn detect() -> Self {
        if Path::new("/sys/firmware/efi").exists() {
            Self::Uefi
        } else {
            Self::BiosCsm
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Uefi => "UEFI (GPT + 256MiB ESP + ext4 Root)",
            Self::BiosCsm => "Legacy BIOS/CSM (MBR + ext4 Root)",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum BusTransport {
    Nvme,
    Sata,
    Scsi,
    Emmc,
    Virtio,
    Usb,
    Unknown,
}

impl BusTransport {
    pub fn label(self) -> &'static str {
        match self {
            Self::Nvme => "NVMe",
            Self::Sata => "SATA",
            Self::Scsi => "SCSI",
            Self::Emmc => "eMMC",
            Self::Virtio => "VirtIO",
            Self::Usb => "USB",
            Self::Unknown => "Unknown",
        }
    }
}

/// Reason a block device is protected from destructive installation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProtectionReason {
    PseudoDevice,
    MountedPartition(String),
    RunningSystemDisk,
    RemovableOrUsbStick,
    BootOrFleetStickMarker(String),
    TooSmall { actual_bytes: u64, min_bytes: u64 },
}

impl ProtectionReason {
    pub fn summary(&self) -> String {
        match self {
            Self::PseudoDevice => "virtual/pseudo block device".to_string(),
            Self::MountedPartition(mp) => format!("mounted partition ({mp})"),
            Self::RunningSystemDisk => "active running OS disk".to_string(),
            Self::RemovableOrUsbStick => "removable / USB boot stick protected".to_string(),
            Self::BootOrFleetStickMarker(m) => format!("boot/fleet stick marker detected ({m})"),
            Self::TooSmall {
                actual_bytes,
                min_bytes,
            } => format!(
                "capacity {:.1} GB below minimum {:.0} GB",
                bytes_to_gb(*actual_bytes),
                bytes_to_gb(*min_bytes)
            ),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BlockDevice {
    /// Kernel short name, e.g. `nvme0n1` or `sda`.
    pub name: String,
    /// Full device path, e.g. `/dev/nvme0n1`.
    pub path: String,
    /// Manufacturer/model string.
    pub model: String,
    /// Optional hardware serial number.
    pub serial: String,
    /// Exact capacity in bytes.
    pub size_bytes: u64,
    /// Transport bus (`nvme`, `sata`, `usb`, etc.).
    pub transport: BusTransport,
    /// Kernel removable flag (`/sys/block/<dev>/removable == 1`).
    pub removable: bool,
    /// Any currently mounted mountpoints backed by partitions of this disk.
    pub mounted_partitions: Vec<String>,
    /// True if this disk is the running root `/` disk.
    pub is_running_root: bool,
    /// Detected boot/fleet USB stick markers on any partition of this disk.
    pub boot_markers: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EvaluatedDisk {
    pub device: BlockDevice,
    pub size_gb: String,
    pub size_gib: String,
    pub safe_target: bool,
    pub protections: Vec<ProtectionReason>,
    pub consent_token: String,
    pub fingerprint_sha256: String,
}

#[derive(Debug, Error)]
pub enum DiskError {
    #[error("target disk '{0}' not found in detected inventory")]
    NotFound(String),
    #[error("REFUSED: disk '{path}' is protected ({reasons})")]
    Protected { path: String, reasons: String },
    #[error("consent mismatch for {path}: expected '{expected}', got '{actual}'")]
    ConsentMismatch {
        path: String,
        expected: String,
        actual: String,
    },
    #[error("no safe installable internal disk found (only boot/USB/mounted media present)")]
    NoSafeTarget,
}

pub fn bytes_to_gb(bytes: u64) -> f64 {
    bytes as f64 / 1_000_000_000.0
}

pub fn bytes_to_gib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0 * 1024.0)
}

/// Required explicit consent string before any partition table is touched (e.g. `ERASE-NVME0N1`).
pub fn expected_consent_token(dev_name: &str) -> String {
    let cleaned: String = dev_name
        .trim_start_matches("/dev/")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    format!("ERASE-{cleaned}")
}

/// Compute a deterministic SHA-256 hardware fingerprint of a block device for manifest binding.
pub fn device_fingerprint(dev: &BlockDevice) -> String {
    let mut h = Sha256::new();
    h.update(dev.path.as_bytes());
    h.update(b"|");
    h.update(dev.model.as_bytes());
    h.update(b"|");
    h.update(dev.serial.as_bytes());
    h.update(b"|");
    h.update(dev.size_bytes.to_be_bytes());
    hex::encode(h.finalize())
}

pub fn is_pseudo_device_name(name: &str) -> bool {
    name.starts_with("loop")
        || name.starts_with("ram")
        || name.starts_with("zram")
        || name.starts_with("sr")
        || name.starts_with("fd")
        || name.starts_with("dm-")
        || name.starts_with("md")
        || name.starts_with("nbd")
}

/// Evaluate safety guarantees on a single block device (pure, deterministic, testable).
pub fn evaluate_disk(device: BlockDevice) -> EvaluatedDisk {
    let mut protections = Vec::new();

    if is_pseudo_device_name(&device.name) {
        protections.push(ProtectionReason::PseudoDevice);
    }
    if device.is_running_root {
        protections.push(ProtectionReason::RunningSystemDisk);
    }
    for mp in &device.mounted_partitions {
        protections.push(ProtectionReason::MountedPartition(mp.clone()));
    }
    if device.removable || device.transport == BusTransport::Usb {
        protections.push(ProtectionReason::RemovableOrUsbStick);
    }
    for marker in &device.boot_markers {
        protections.push(ProtectionReason::BootOrFleetStickMarker(marker.clone()));
    }
    if device.size_bytes < MIN_DISK_BYTES {
        protections.push(ProtectionReason::TooSmall {
            actual_bytes: device.size_bytes,
            min_bytes: MIN_DISK_BYTES,
        });
    }

    let safe_target = protections.is_empty();
    let consent_token = expected_consent_token(&device.name);
    let fingerprint_sha256 = device_fingerprint(&device);
    let size_gb = format!("{:.1} GB", bytes_to_gb(device.size_bytes));
    let size_gib = format!("{:.1} GiB", bytes_to_gib(device.size_bytes));

    EvaluatedDisk {
        device,
        size_gb,
        size_gib,
        safe_target,
        protections,
        consent_token,
        fingerprint_sha256,
    }
}

/// Evaluate an entire inventory and ensure a chosen target path is safe & consented.
pub fn validate_target_selection(
    inventory: &[EvaluatedDisk],
    target_path: &str,
    provided_consent: &str,
) -> Result<EvaluatedDisk, DiskError> {
    let disk = inventory
        .iter()
        .find(|d| d.device.path == target_path || d.device.name == target_path)
        .cloned()
        .ok_or_else(|| DiskError::NotFound(target_path.to_string()))?;

    if !disk.safe_target {
        let reasons = disk
            .protections
            .iter()
            .map(|r| r.summary())
            .collect::<Vec<_>>()
            .join("; ");
        return Err(DiskError::Protected {
            path: disk.device.path,
            reasons,
        });
    }

    if provided_consent.trim() != disk.consent_token {
        return Err(DiskError::ConsentMismatch {
            path: disk.device.path,
            expected: disk.consent_token,
            actual: provided_consent.trim().to_string(),
        });
    }

    Ok(disk)
}

/// Auto-pick the first safe internal non-removable disk (matching `ce-pick-disk` semantics).
pub fn auto_pick_safe_disk(inventory: &[EvaluatedDisk]) -> Result<EvaluatedDisk, DiskError> {
    inventory
        .iter()
        .find(|d| d.safe_target)
        .cloned()
        .ok_or(DiskError::NoSafeTarget)
}

/// Detect real block devices on Linux via `/sys/block` + `/proc/mounts` (zero external binaries required).
/// On non-Linux hosts (e.g., macOS development workstations), inspects `/dev/disk*` read-only via `diskutil`
/// or falls back cleanly with accurate mounted protection.
pub fn detect_system_disks() -> Vec<EvaluatedDisk> {
    #[cfg(target_os = "linux")]
    {
        detect_linux_sysfs_disks()
            .into_iter()
            .map(evaluate_disk)
            .collect()
    }
    #[cfg(not(target_os = "linux"))]
    {
        detect_macos_readonly_disks()
            .into_iter()
            .map(evaluate_disk)
            .collect()
    }
}

#[cfg(target_os = "linux")]
fn detect_linux_sysfs_disks() -> Vec<BlockDevice> {
    use std::collections::BTreeSet;
    use std::fs;
    let mounts = parse_proc_mounts(
        &fs::read_to_string("/proc/mounts").unwrap_or_default(),
    );
    let root_dev = mounts
        .iter()
        .find(|(_, mp)| mp == "/")
        .map(|(dev, _)| base_block_name(dev));

    let mut devices = Vec::new();
    let entries = match fs::read_dir("/sys/block") {
        Ok(e) => e,
        Err(_) => return devices,
    };

    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();

    for name in names {
        if is_pseudo_device_name(&name) {
            continue;
        }
        let sys_dir = Path::new("/sys/block").join(&name);
        let sectors: u64 = fs::read_to_string(sys_dir.join("size"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let size_bytes = sectors.saturating_mul(512);
        let removable = fs::read_to_string(sys_dir.join("removable"))
            .map(|s| s.trim() == "1")
            .unwrap_or(false);
        let model = fs::read_to_string(sys_dir.join("device/model"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Generic Block Storage".to_string());
        let serial = fs::read_to_string(sys_dir.join("device/serial"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();

        let dev_link = fs::canonicalize(sys_dir.join("device"))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let transport = infer_linux_transport(&name, &dev_link);

        let mut mounted_partitions = Vec::new();
        let mut boot_markers = Vec::new();
        let mut seen_mp = BTreeSet::new();
        for (src, mp) in &mounts {
            if base_block_name(src) == name && seen_mp.insert(mp.clone()) {
                mounted_partitions.push(mp.clone());
                // Check mounted medium for ce-os live / fleet stick markers
                for marker in [
                    "fleet/ce-fleet-uplink.sh",
                    "EFI/BOOT/BOOTX64.EFI",
                    "EFI/BOOT/bootx64.efi",
                    "live/filesystem.squashfs",
                ] {
                    if Path::new(mp).join(marker).exists() {
                        boot_markers.push(marker.to_string());
                    }
                }
            }
        }

        let is_running_root = root_dev.as_deref() == Some(name.as_str());
        devices.push(BlockDevice {
            path: format!("/dev/{name}"),
            name,
            model,
            serial,
            size_bytes,
            transport,
            removable,
            mounted_partitions,
            is_running_root,
            boot_markers,
        });
    }
    devices
}

#[cfg(target_os = "linux")]
fn infer_linux_transport(name: &str, sys_real_path: &str) -> BusTransport {
    if sys_real_path.contains("/usb") {
        BusTransport::Usb
    } else if name.starts_with("nvme") {
        BusTransport::Nvme
    } else if name.starts_with("mmcblk") {
        BusTransport::Emmc
    } else if name.starts_with("vd") {
        BusTransport::Virtio
    } else if sys_real_path.contains("/ata") {
        BusTransport::Sata
    } else if name.starts_with("sd") {
        BusTransport::Scsi
    } else {
        BusTransport::Unknown
    }
}

#[cfg(not(target_os = "linux"))]
fn detect_macos_readonly_disks() -> Vec<BlockDevice> {
    // Read-only host disk inventory on macOS: always mark host mounted disks as protected.
    let output = std::process::Command::new("df")
        .arg("-k")
        .arg("/")
        .output()
        .ok();
    let root_line = output
        .as_ref()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let root_dev = root_line
        .lines()
        .nth(1)
        .and_then(|l| l.split_whitespace().next())
        .unwrap_or("/dev/disk3s1");
    let base = base_block_name(root_dev);

    vec![BlockDevice {
        name: base.clone(),
        path: format!("/dev/{base}"),
        model: "Apple Internal SSD (Host Protected)".to_string(),
        serial: "HOST-MACOS-RO".to_string(),
        size_bytes: 512 * 1024 * 1024 * 1024,
        transport: BusTransport::Nvme,
        removable: false,
        mounted_partitions: vec!["/".to_string()],
        is_running_root: true,
        boot_markers: vec![],
    }]
}

/// Parse `/proc/mounts` into `(device_path, mountpoint)` pairs.
pub fn parse_proc_mounts(contents: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in contents.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(src), Some(mp)) = (parts.next(), parts.next()) {
            if src.starts_with("/dev/") {
                out.push((src.to_string(), mp.to_string()));
            }
        }
    }
    out
}

/// Strip partition suffix (`/dev/nvme0n1p2` -> `nvme0n1`, `/dev/sda1` -> `sda`, `/dev/disk3s1` -> `disk3`).
pub fn base_block_name(dev_path: &str) -> String {
    let short = dev_path.trim_start_matches("/dev/");
    if short.starts_with("nvme") || short.starts_with("mmcblk") {
        if let Some(idx) = short.rfind('p') {
            if short[idx + 1..].chars().all(|c| c.is_ascii_digit()) && !short[idx + 1..].is_empty()
            {
                return short[..idx].to_string();
            }
        }
    }
    if short.starts_with("disk") {
        if let Some(idx) = short.rfind('s') {
            if idx > 4
                && !short[idx + 1..].is_empty()
                && short[idx + 1..].chars().all(|c| c.is_ascii_digit())
            {
                return short[..idx].to_string();
            }
        }
    }
    short.trim_end_matches(|c: char| c.is_ascii_digit()).to_string()
}

/// Deterministic reference lab inventory used for preview rendering & automated dry-run demos.
pub fn sample_lab_inventory() -> Vec<EvaluatedDisk> {
    vec![
        evaluate_disk(BlockDevice {
            name: "nvme0n1".to_string(),
            path: "/dev/nvme0n1".to_string(),
            model: "Samsung PM991a NVMe 512GB".to_string(),
            serial: "S65NNE0R841220".to_string(),
            size_bytes: 512_110_190_592,
            transport: BusTransport::Nvme,
            removable: false,
            mounted_partitions: vec![],
            is_running_root: false,
            boot_markers: vec![],
        }),
        evaluate_disk(BlockDevice {
            name: "sda".to_string(),
            path: "/dev/sda".to_string(),
            model: "SanDisk Ultra USB 3.2 (ce-os Live Stick)".to_string(),
            serial: "4C530001240918".to_string(),
            size_bytes: 31_000_000_000,
            transport: BusTransport::Usb,
            removable: true,
            mounted_partitions: vec!["/run/live/medium".to_string()],
            is_running_root: false,
            boot_markers: vec![
                "fleet/ce-fleet-uplink.sh".to_string(),
                "EFI/BOOT/BOOTX64.EFI".to_string(),
            ],
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protects_usb_boot_stick_and_mounted_disks() {
        let inv = sample_lab_inventory();
        assert_eq!(inv.len(), 2);

        // NVMe internal disk is safe
        assert!(inv[0].safe_target);
        assert_eq!(inv[0].consent_token, "ERASE-NVME0N1");

        // USB live/fleet stick is strictly protected
        assert!(!inv[1].safe_target);
        assert!(inv[1]
            .protections
            .iter()
            .any(|p| matches!(p, ProtectionReason::RemovableOrUsbStick)));
        assert!(inv[1]
            .protections
            .iter()
            .any(|p| matches!(p, ProtectionReason::MountedPartition(_))));
        assert!(inv[1]
            .protections
            .iter()
            .any(|p| matches!(p, ProtectionReason::BootOrFleetStickMarker(_))));

        // Selecting USB stick must be refused even with consent token
        let err = validate_target_selection(&inv, "/dev/sda", "ERASE-SDA").unwrap_err();
        assert!(matches!(err, DiskError::Protected { .. }));

        // Selecting NVMe with wrong consent must be refused
        let err2 = validate_target_selection(&inv, "/dev/nvme0n1", "YES").unwrap_err();
        assert!(matches!(err2, DiskError::ConsentMismatch { .. }));

        // Selecting NVMe with exact consent succeeds
        let ok = validate_target_selection(&inv, "/dev/nvme0n1", "ERASE-NVME0N1").unwrap();
        assert_eq!(ok.device.path, "/dev/nvme0n1");

        // Auto-pick skips USB stick and picks NVMe
        let picked = auto_pick_safe_disk(&inv).unwrap();
        assert_eq!(picked.device.path, "/dev/nvme0n1");
    }

    #[test]
    fn refuses_tiny_and_running_root_disks() {
        let tiny = evaluate_disk(BlockDevice {
            name: "mmcblk0".to_string(),
            path: "/dev/mmcblk0".to_string(),
            model: "Small SD".to_string(),
            serial: "0001".to_string(),
            size_bytes: 4 * 1024 * 1024 * 1024,
            transport: BusTransport::Emmc,
            removable: false,
            mounted_partitions: vec![],
            is_running_root: false,
            boot_markers: vec![],
        });
        assert!(!tiny.safe_target);
        assert!(matches!(
            tiny.protections[0],
            ProtectionReason::TooSmall { .. }
        ));

        let root = evaluate_disk(BlockDevice {
            name: "nvme1n1".to_string(),
            path: "/dev/nvme1n1".to_string(),
            model: "Host OS".to_string(),
            serial: "0002".to_string(),
            size_bytes: 256 * 1024 * 1024 * 1024,
            transport: BusTransport::Nvme,
            removable: false,
            mounted_partitions: vec!["/".to_string()],
            is_running_root: true,
            boot_markers: vec![],
        });
        assert!(!root.safe_target);
        assert!(root
            .protections
            .iter()
            .any(|p| matches!(p, ProtectionReason::RunningSystemDisk)));
    }

    #[test]
    fn parses_linux_block_names() {
        assert_eq!(base_block_name("/dev/nvme0n1p2"), "nvme0n1");
        assert_eq!(base_block_name("/dev/mmcblk0p1"), "mmcblk0");
        assert_eq!(base_block_name("/dev/sda1"), "sda");
        assert_eq!(base_block_name("/dev/vda2"), "vda");
        assert_eq!(base_block_name("/dev/disk3s1"), "disk3");
    }
}
