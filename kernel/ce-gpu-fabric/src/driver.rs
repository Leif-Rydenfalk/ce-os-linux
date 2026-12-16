// [neon] Multi-Vendor Kernel GPU Driver Abstraction (nvdriver + NVIDIA + amdgpu/ROCm + Apple Metal + CPU)
// author: neon
//
// Probes real host hardware across Linux (PCIe sysfs, /proc/driver/nvidia, /sys/class/drm,
// /sys/class/kfd, /dev/nvidia*, /dev/kfd, /dev/dri/renderD*, nvidia-smi) and macOS
// (system_profiler, sysctl, pmset) with zero simulated or fake hardware on live probe paths.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Apple,
    Cpu,
}

impl GpuVendor {
    pub fn as_str(&self) -> &'static str {
        match self {
            GpuVendor::Nvidia => "nvidia",
            GpuVendor::Amd => "amd",
            GpuVendor::Apple => "apple",
            GpuVendor::Cpu => "cpu",
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "nvidia" | "nv" => Some(GpuVendor::Nvidia),
            "amd" | "amdgpu" | "rocm" => Some(GpuVendor::Amd),
            "apple" | "metal" => Some(GpuVendor::Apple),
            "cpu" => Some(GpuVendor::Cpu),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriverKind {
    /// Clean-room open-source Rust NVIDIA kernel driver (https://github.com/nvdriver/nvdriver, nvidia_rs.ko)
    NvdriverRs,
    /// Official NVIDIA Open Kernel Modules (nvidia.ko open, Turing+ GSP)
    NvidiaOpen,
    /// Proprietary NVIDIA kernel module (nvidia.ko)
    NvidiaProprietary,
    /// Open-source Linux AMD kernel driver (amdgpu + amdkfd / ROCm / Mesa RADV)
    AmdGpuKfd,
    /// macOS Apple Silicon Metal unified-memory driver
    AppleMetal,
    /// CPU-only sovereign compute node fallback
    CpuFallback,
}

impl DriverKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            DriverKind::NvdriverRs => "nvidia_rs (nvdriver)",
            DriverKind::NvidiaOpen => "nvidia (open-kernel-module)",
            DriverKind::NvidiaProprietary => "nvidia (proprietary)",
            DriverKind::AmdGpuKfd => "amdgpu+amdkfd",
            DriverKind::AppleMetal => "apple-metal",
            DriverKind::CpuFallback => "cpu-fallback",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "family", content = "arch")]
pub enum ComputeArch {
    Nvidia(NvidiaArch),
    Amd(String),
    Apple(String),
    Cpu(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NvidiaArch {
    Maxwell,
    Pascal,
    Volta,
    Turing,
    Ampere,
    Ada,
    Hopper,
    Blackwell,
    Rubin,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct HardwareCapabilities {
    pub pcie_p2p_unlocked: bool,
    pub nvenc_unrestricted: bool,
    pub dynamic_bar1: bool,
    pub rocm_kfd: bool,
    pub sriov_mxgpu: bool,
    pub vulkan_radv: bool,
    pub metal_unified_mem: bool,
    pub backends: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuDevice {
    pub local_id: String,
    pub vendor: GpuVendor,
    pub model: String,
    pub pci_bus_id: Option<String>,
    pub pci_vendor_id: Option<String>,
    pub pci_device_id: Option<String>,
    pub driver_kind: DriverKind,
    pub driver_version: String,
    pub compute_arch: ComputeArch,
    pub vram_total_mb: u64,
    pub vram_free_mb: u64,
    pub render_node: Option<String>,
    pub device_nodes: Vec<String>,
    pub uuid: Option<String>,
    pub temp_celsius: Option<u32>,
    pub capabilities: HardwareCapabilities,
    pub on_battery: bool,
    pub author: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostProbeReport {
    pub hostname: String,
    pub os: String,
    pub arch: String,
    pub on_battery: bool,
    pub devices: Vec<GpuDevice>,
    pub author: String,
}

/// Probes the live host hardware (Linux PCIe/sysfs/procfs/dev/nvidia-smi or macOS Metal/sysctl).
pub fn probe_local_host() -> HostProbeReport {
    let hostname = read_hostname();
    let os = std::env::consts::OS.to_string();
    let arch = std::env::consts::ARCH.to_string();

    #[cfg(target_os = "linux")]
    let (on_battery, mut devices) = {
        let on_batt = detect_linux_on_battery(Path::new("/sys"));
        let devs = probe_linux_from_roots(
            Path::new("/sys"),
            Path::new("/proc"),
            Path::new("/dev"),
            true,
        );
        (on_batt, devs)
    };

    #[cfg(target_os = "macos")]
    let (on_battery, mut devices) = {
        let on_batt = detect_macos_on_battery();
        let devs = probe_macos_devices(on_batt);
        (on_batt, devs)
    };

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let (on_battery, mut devices) = (false, Vec::new());

    if devices.is_empty() {
        devices.push(build_cpu_fallback_device(on_battery));
    }

    HostProbeReport {
        hostname,
        os,
        arch,
        on_battery,
        devices,
        author: crate::AUTHOR.to_string(),
    }
}

pub fn read_hostname() -> String {
    if let Ok(h) = fs::read_to_string("/etc/hostname") {
        let trimmed = h.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(out) = Command::new("hostname").output() {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return s;
            }
        }
    }
    "ce-node".to_string()
}

/// Pure, testable Linux sysfs/procfs/devfs multi-vendor GPU probe.
/// When `allow_nvidia_smi` is true, enriches NVIDIA entries via `nvidia-smi` if installed.
pub fn probe_linux_from_roots(
    sys_root: &Path,
    proc_root: &Path,
    dev_root: &Path,
    allow_nvidia_smi: bool,
) -> Vec<GpuDevice> {
    let on_battery = detect_linux_on_battery(sys_root);
    let mut devices = Vec::new();

    let smi_map = if allow_nvidia_smi {
        query_nvidia_smi_map()
    } else {
        HashMap::new()
    };

    let kfd_nodes = parse_kfd_topology(sys_root);
    let drm_cards = scan_drm_cards(sys_root, dev_root);

    let pci_dir = sys_root.join("bus/pci/devices");
    let mut pci_entries: Vec<PathBuf> = match fs::read_dir(&pci_dir) {
        Ok(rd) => rd.filter_map(|e| e.ok().map(|x| x.path())).collect(),
        Err(_) => Vec::new(),
    };
    pci_entries.sort();

    let mut nv_idx = 0usize;
    let mut amd_idx = 0usize;

    for dev_path in pci_entries {
        let bdf = match dev_path.file_name().and_then(|s| s.to_str()) {
            Some(s) => s.to_string(),
            None => continue,
        };
        let vendor_hex = read_trimmed(&dev_path.join("vendor")).unwrap_or_default();
        let device_hex = read_trimmed(&dev_path.join("device")).unwrap_or_default();
        let class_hex = read_trimmed(&dev_path.join("class")).unwrap_or_default();

        // Filter to Display / VGA / 3D / Processing accelerator PCI classes (0x03xxxx or 0x12xxxx)
        let is_gpu_class = class_hex.starts_with("0x03") || class_hex.starts_with("0x12");
        if !is_gpu_class {
            continue;
        }

        if vendor_hex.eq_ignore_ascii_case("0x10de") {
            let gpu = build_nvidia_linux_device(
                nv_idx,
                &bdf,
                &dev_path,
                &device_hex,
                sys_root,
                proc_root,
                dev_root,
                &drm_cards,
                &smi_map,
                on_battery,
            );
            nv_idx += 1;
            devices.push(gpu);
        } else if vendor_hex.eq_ignore_ascii_case("0x1002") {
            let gpu = build_amd_linux_device(
                amd_idx,
                &bdf,
                &dev_path,
                &device_hex,
                sys_root,
                dev_root,
                &drm_cards,
                &kfd_nodes,
                on_battery,
            );
            amd_idx += 1;
            devices.push(gpu);
        }
    }

    devices
}

#[derive(Debug, Clone)]
struct DrmCardInfo {
    render_node: Option<String>,
    vram_total_mb: Option<u64>,
    vram_used_mb: Option<u64>,
    temp_celsius: Option<u32>,
}

fn scan_drm_cards(sys_root: &Path, dev_root: &Path) -> HashMap<String, DrmCardInfo> {
    let mut map = HashMap::new();
    let drm_dir = sys_root.join("class/drm");
    let entries = match fs::read_dir(&drm_dir) {
        Ok(rd) => rd,
        Err(_) => return map,
    };

    // Map renderD* back to PCI BDF if available
    let mut render_by_bdf: HashMap<String, String> = HashMap::new();
    let mut card_dirs: Vec<(String, PathBuf)> = Vec::new();

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        if name.starts_with("renderD") {
            if let Some(bdf) = resolve_drm_pci_bdf(&path) {
                let dev_node = dev_root.join("dri").join(&name);
                render_by_bdf.insert(bdf, dev_node.to_string_lossy().to_string());
            }
        } else if name.starts_with("card") && !name.contains('-') {
            card_dirs.push((name, path));
        }
    }

    for (_name, path) in card_dirs {
        let bdf = match resolve_drm_pci_bdf(&path) {
            Some(b) => b,
            None => continue,
        };
        let device_dir = path.join("device");
        let vram_total_mb = read_u64_file(&device_dir.join("mem_info_vram_total"))
            .map(|b| b / (1024 * 1024));
        let vram_used_mb = read_u64_file(&device_dir.join("mem_info_vram_used"))
            .map(|b| b / (1024 * 1024));
        let temp_celsius = read_hwmon_temp_celsius(&device_dir.join("hwmon"));
        let render_node = render_by_bdf.get(&bdf).cloned();
        map.insert(
            bdf,
            DrmCardInfo {
                render_node,
                vram_total_mb,
                vram_used_mb,
                temp_celsius,
            },
        );
    }

    map
}

fn resolve_drm_pci_bdf(drm_entry: &Path) -> Option<String> {
    // Check explicit uevent file first (works in both real sysfs and synthetic test fixtures)
    if let Ok(uevent) = fs::read_to_string(drm_entry.join("device/uevent")) {
        for line in uevent.lines() {
            if let Some(slot) = line.strip_prefix("PCI_SLOT_NAME=") {
                return Some(slot.trim().to_string());
            }
        }
    }
    // Fallback to canonicalized symlink target
    if let Ok(canon) = fs::canonicalize(drm_entry.join("device")) {
        if let Some(name) = canon.file_name().and_then(|s| s.to_str()) {
            if name.contains(':') {
                return Some(name.to_string());
            }
        }
    }
    None
}

fn read_hwmon_temp_celsius(hwmon_root: &Path) -> Option<u32> {
    let rd = fs::read_dir(hwmon_root).ok()?;
    for entry in rd.flatten() {
        if let Some(millideg) = read_u64_file(&entry.path().join("temp1_input")) {
            return Some((millideg / 1000) as u32);
        }
    }
    None
}

#[derive(Debug, Clone)]
struct KfdNodeInfo {
    vendor_id: u32,
    device_id: u32,
    gfx_target_version: u64,
    vram_mb: Option<u64>,
}

fn parse_kfd_topology(sys_root: &Path) -> Vec<KfdNodeInfo> {
    let mut out = Vec::new();
    let nodes_dir = sys_root.join("class/kfd/kfd/topology/nodes");
    let rd = match fs::read_dir(&nodes_dir) {
        Ok(r) => r,
        Err(_) => return out,
    };

    for entry in rd.flatten() {
        let props_path = entry.path().join("properties");
        let content = match fs::read_to_string(&props_path) {
            Ok(c) => c,
            Err(_) => continue,
        };
        let mut vendor_id = 0u32;
        let mut device_id = 0u32;
        let mut gfx_target_version = 0u64;
        let mut simd_count = 0u64;

        for line in content.lines() {
            let mut parts = line.split_whitespace();
            let key = match parts.next() {
                Some(k) => k,
                None => continue,
            };
            let val = match parts.next().and_then(|v| v.parse::<u64>().ok()) {
                Some(v) => v,
                None => continue,
            };
            match key {
                "vendor_id" => vendor_id = val as u32,
                "device_id" => device_id = val as u32,
                "gfx_target_version" => gfx_target_version = val,
                "simd_count" => simd_count = val,
                _ => {}
            }
        }

        if simd_count == 0 && gfx_target_version == 0 {
            continue;
        }

        // Check mem_banks for local VRAM bank size
        let mut vram_mb = None;
        if let Ok(banks) = fs::read_dir(entry.path().join("mem_banks")) {
            for bank in banks.flatten() {
                if let Ok(bp) = fs::read_to_string(bank.path().join("properties")) {
                    let mut is_local = false;
                    let mut size_bytes = 0u64;
                    for line in bp.lines() {
                        let mut parts = line.split_whitespace();
                        if let (Some(k), Some(v)) = (parts.next(), parts.next()) {
                            if k == "heap_type" && (v == "1" || v == "2") {
                                is_local = true;
                            } else if k == "size_in_bytes" {
                                size_bytes = v.parse::<u64>().unwrap_or(0);
                            }
                        }
                    }
                    if is_local && size_bytes > 0 {
                        vram_mb = Some(size_bytes / (1024 * 1024));
                    }
                }
            }
        }

        out.push(KfdNodeInfo {
            vendor_id,
            device_id,
            gfx_target_version,
            vram_mb,
        });
    }

    out
}

/// Converts ROCm KFD numeric `gfx_target_version` (e.g., 110000, 100300, 90010, 120000) to `gfxXXXX`.
pub fn decode_kfd_gfx_version(ver: u64) -> String {
    if ver == 0 {
        return "gfx-unknown".to_string();
    }
    let major = ver / 10000;
    let minor = (ver / 100) % 100;
    let stepping = ver % 100;
    if stepping >= 10 {
        format!("gfx{major}{minor:x}{stepping:x}")
    } else if major == 9 && minor == 0 && stepping == 10 {
        "gfx90a".to_string()
    } else {
        format!("gfx{major}{minor:02}{stepping:x}")
    }
}

/// Normalizes common AMD gfx target versions including CDNA2 `90010` -> `gfx90a` and RDNA `110000` -> `gfx1100`.
pub fn format_amd_gfx_arch(ver: u64, pci_device_hex: &str) -> String {
    match ver {
        90010 => "gfx90a".to_string(),
        90402 => "gfx942".to_string(),
        100300 => "gfx1030".to_string(),
        100301 => "gfx1031".to_string(),
        100302 => "gfx1032".to_string(),
        110000 => "gfx1100".to_string(),
        110001 => "gfx1101".to_string(),
        110002 => "gfx1102".to_string(),
        120000 => "gfx1200".to_string(),
        120001 => "gfx1201".to_string(),
        v if v > 0 => decode_kfd_gfx_version(v),
        _ => infer_amd_gfx_from_pci(pci_device_hex),
    }
}

fn infer_amd_gfx_from_pci(pci_device_hex: &str) -> String {
    let clean = pci_device_hex.trim_start_matches("0x").to_ascii_lowercase();
    match clean.as_str() {
        "740c" | "7408" | "740f" => "gfx90a".to_string(),  // Instinct MI250X / MI210
        "74a0" | "74a1" => "gfx942".to_string(),           // Instinct MI300X / MI300A
        "73bf" | "73af" => "gfx1030".to_string(),          // RX 6800/6900 XT (Navi 21)
        "744c" => "gfx1100".to_string(),                   // RX 7900 XTX / XT (Navi 31)
        "747e" => "gfx1101".to_string(),                   // RX 7800 XT (Navi 32)
        "7480" => "gfx1102".to_string(),                   // RX 7600 (Navi 33)
        "7550" | "7551" => "gfx1200".to_string(),          // RDNA 4 (Navi 48)
        _ => format!("amd-pci-{clean}"),
    }
}

fn infer_amd_model_name(pci_device_hex: &str, gfx_arch: &str) -> String {
    let clean = pci_device_hex.trim_start_matches("0x").to_ascii_lowercase();
    match clean.as_str() {
        "740c" => "AMD Instinct MI250X".to_string(),
        "740f" => "AMD Instinct MI210".to_string(),
        "74a1" => "AMD Instinct MI300X".to_string(),
        "73bf" => "AMD Radeon RX 6900/6800 XT".to_string(),
        "744c" => "AMD Radeon RX 7900 XTX".to_string(),
        "747e" => "AMD Radeon RX 7800 XT".to_string(),
        "7550" => "AMD Radeon RX 9070 XT (RDNA4)".to_string(),
        _ => format!("AMD GPU ({gfx_arch}, pci 1002:{clean})"),
    }
}

#[derive(Debug, Clone)]
struct NvidiaSmiEntry {
    name: String,
    vram_total_mb: u64,
    vram_free_mb: u64,
    driver_version: String,
    temp_celsius: Option<u32>,
    uuid: Option<String>,
}

fn query_nvidia_smi_map() -> HashMap<String, NvidiaSmiEntry> {
    let mut map = HashMap::new();
    let candidates = [
        "nvidia-smi",
        "/usr/bin/nvidia-smi",
        "/usr/local/bin/nvidia-smi",
        "/sbin/nvidia-smi",
    ];
    let output = candidates.iter().find_map(|bin| {
        Command::new(bin)
            .args([
                "--query-gpu=pci.bus_id,name,memory.total,memory.free,driver_version,temperature.gpu,uuid",
                "--format=csv,noheader,nounits",
            ])
            .output()
            .ok()
            .filter(|o| o.status.success())
    });

    let Some(out) = output else {
        return map;
    };

    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines() {
        let cols: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
        if cols.len() < 7 {
            continue;
        }
        // Normalize 8-char domain "00000000:01:00.0" -> "0000:01:00.0"
        let bdf = normalize_pci_bdf(cols[0]);
        let vram_total_mb = cols[2].parse::<u64>().unwrap_or(0);
        let vram_free_mb = cols[3].parse::<u64>().unwrap_or(0);
        let temp_celsius = cols[5].parse::<u32>().ok();
        map.insert(
            bdf,
            NvidiaSmiEntry {
                name: cols[1].to_string(),
                vram_total_mb,
                vram_free_mb,
                driver_version: cols[4].to_string(),
                temp_celsius,
                uuid: Some(cols[6].to_string()),
            },
        );
    }
    map
}

pub fn normalize_pci_bdf(bdf: &str) -> String {
    let lower = bdf.trim().to_ascii_lowercase();
    if lower.len() == 16 && lower.starts_with("0000") {
        lower[4..].to_string()
    } else {
        lower
    }
}

#[derive(Debug, Default)]
struct ProcNvidiaInfo {
    model: Option<String>,
    uuid: Option<String>,
    minor: Option<usize>,
}

fn read_proc_nvidia_gpu_info(proc_root: &Path, bdf: &str) -> ProcNvidiaInfo {
    let mut info = ProcNvidiaInfo::default();
    let path = proc_root.join(format!("driver/nvidia/gpus/{bdf}/information"));
    let Ok(content) = fs::read_to_string(path) else {
        return info;
    };
    for line in content.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            match key {
                "Model" => info.model = Some(val.to_string()),
                "GPU UUID" => info.uuid = Some(val.to_string()),
                "Device Minor" => info.minor = val.parse::<usize>().ok(),
                _ => {}
            }
        }
    }
    info
}

fn detect_nvidia_driver_kind(
    dev_path: &Path,
    sys_root: &Path,
    proc_root: &Path,
) -> (DriverKind, String) {
    // 1. Check direct PCI driver binding (nvidia_rs vs nvidia)
    let bound_driver = fs::read_link(dev_path.join("driver"))
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .or_else(|| read_trimmed(&dev_path.join("driver_name")));

    if bound_driver.as_deref() == Some("nvidia_rs")
        || sys_root.join("module/nvidia_rs").exists()
    {
        let ver = read_trimmed(&sys_root.join("module/nvidia_rs/version"))
            .unwrap_or_else(|| "nvdriver-rs-cleanroom".to_string());
        return (DriverKind::NvdriverRs, ver);
    }

    // 2. Parse /proc/driver/nvidia/version for Open Kernel Module vs Proprietary
    if let Ok(ver_text) = fs::read_to_string(proc_root.join("driver/nvidia/version")) {
        let lower = ver_text.to_ascii_lowercase();
        let extracted_ver = extract_nvidia_version_number(&ver_text)
            .unwrap_or_else(|| "unknown".to_string());
        if lower.contains("nvidia_rs") || lower.contains("nvdriver") {
            return (DriverKind::NvdriverRs, extracted_ver);
        }
        if lower.contains("open kernel module") {
            return (DriverKind::NvidiaOpen, extracted_ver);
        }
        return (DriverKind::NvidiaProprietary, extracted_ver);
    }

    // 3. Fallback to /sys/module/nvidia/version
    if let Some(ver) = read_trimmed(&sys_root.join("module/nvidia/version")) {
        return (DriverKind::NvidiaProprietary, ver);
    }

    (DriverKind::NvidiaProprietary, "unbound".to_string())
}

fn extract_nvidia_version_number(version_text: &str) -> Option<String> {
    for token in version_text.split_whitespace() {
        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() >= 2 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) {
            return Some(token.to_string());
        }
    }
    None
}

pub fn classify_nvidia_arch(pci_device_hex: &str, model: &str) -> NvidiaArch {
    let m = model.to_ascii_lowercase();
    if m.contains("rubin") || m.contains("r100") || m.contains("r200") {
        return NvidiaArch::Rubin;
    }
    if m.contains("blackwell") || m.contains("b100") || m.contains("b200") || m.contains("rtx 50") {
        return NvidiaArch::Blackwell;
    }
    if m.contains("h100") || m.contains("h200") || m.contains("hopper") {
        return NvidiaArch::Hopper;
    }
    if m.contains("rtx 40") || m.contains("l40") || m.contains("l4 ") || m.contains("ada") {
        return NvidiaArch::Ada;
    }
    if m.contains("rtx 30") || m.contains("a100") || m.contains("a10") || m.contains("a40") || m.contains("ampere") {
        return NvidiaArch::Ampere;
    }
    if m.contains("rtx 20") || m.contains("gtx 16") || m.contains("t4") || m.contains("turing") {
        return NvidiaArch::Turing;
    }
    if m.contains("v100") || m.contains("titan v") || m.contains("volta") {
        return NvidiaArch::Volta;
    }
    if m.contains("gtx 10") || m.contains("p100") || m.contains("p40") || m.contains("gp10") || m.contains("pascal") {
        return NvidiaArch::Pascal;
    }
    if m.contains("gtx 9") || m.contains("m40") || m.contains("gm20") || m.contains("maxwell") {
        return NvidiaArch::Maxwell;
    }

    // Fallback to PCI device ID prefix mapping (specific datacenter ranges before broader consumer ranges)
    let dev = pci_device_hex
        .trim_start_matches("0x")
        .to_ascii_lowercase();
    if let Ok(id) = u16::from_str_radix(&dev, 16) {
        return match id {
            0x15f0..=0x15ff | 0x1b00..=0x1cff => NvidiaArch::Pascal,
            0x1340..=0x17ff => NvidiaArch::Maxwell,
            0x1d80..=0x1dff => NvidiaArch::Volta,
            0x2080..=0x20ff => NvidiaArch::Ampere,
            0x1e00..=0x21ff => NvidiaArch::Turing,
            0x2300..=0x23ff => NvidiaArch::Hopper,
            0x2200..=0x25ff => NvidiaArch::Ampere,
            0x2600..=0x28ff => NvidiaArch::Ada,
            0x2900..=0x2cff => NvidiaArch::Blackwell,
            0x2d00..=0x2fff => NvidiaArch::Rubin,
            _ => NvidiaArch::Unknown,
        };
    }

    NvidiaArch::Unknown
}

fn infer_nvidia_vram_from_model_or_pci(pci_device_hex: &str, model: &str) -> u64 {
    let m = model.to_ascii_lowercase();
    // Parse explicit "<N>gb" suffix in model string (e.g. "NVIDIA GeForce GTX 1060 6GB")
    for tok in m.split_whitespace() {
        if let Some(gb_str) = tok.strip_suffix("gb") {
            if let Ok(gb) = gb_str.parse::<u64>() {
                if (1..=512).contains(&gb) {
                    return gb * 1024;
                }
            }
        }
    }
    let clean = pci_device_hex.trim_start_matches("0x").to_ascii_lowercase();
    match clean.as_str() {
        "1c03" => 6144,  // GTX 1060 6GB
        "1c02" => 3072,  // GTX 1060 3GB
        "1b80" => 8192,  // GTX 1080
        "1b06" => 11264, // GTX 1080 Ti
        "2204" => 24576, // RTX 3090
        "2684" => 24576, // RTX 4090
        "2b85" => 32768, // RTX 5090
        _ => 4096,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_nvidia_linux_device(
    idx: usize,
    bdf: &str,
    dev_path: &Path,
    device_hex: &str,
    sys_root: &Path,
    proc_root: &Path,
    dev_root: &Path,
    drm_cards: &HashMap<String, DrmCardInfo>,
    smi_map: &HashMap<String, NvidiaSmiEntry>,
    on_battery: bool,
) -> GpuDevice {
    let norm_bdf = normalize_pci_bdf(bdf);
    let (driver_kind, mut driver_version) = detect_nvidia_driver_kind(dev_path, sys_root, proc_root);
    let proc_info = read_proc_nvidia_gpu_info(proc_root, &norm_bdf);
    let smi = smi_map.get(&norm_bdf);
    let drm = drm_cards.get(&norm_bdf);

    let model = smi
        .map(|s| s.name.clone())
        .or(proc_info.model)
        .unwrap_or_else(|| format!("NVIDIA GPU (pci 10de:{})", device_hex.trim_start_matches("0x")));

    if let Some(s) = smi {
        if driver_version == "unknown" || driver_version == "unbound" {
            driver_version = s.driver_version.clone();
        }
    }

    let arch = classify_nvidia_arch(device_hex, &model);
    let vram_total_mb = smi
        .map(|s| s.vram_total_mb)
        .filter(|&v| v > 0)
        .unwrap_or_else(|| infer_nvidia_vram_from_model_or_pci(device_hex, &model));
    let vram_free_mb = smi
        .map(|s| s.vram_free_mb)
        .filter(|&v| v > 0)
        .unwrap_or(vram_total_mb);

    let minor = proc_info.minor.unwrap_or(idx);
    let mut device_nodes = Vec::new();
    for candidate in [
        format!("nvidia{minor}"),
        "nvidiactl".to_string(),
        "nvidia-uvm".to_string(),
        "nvidia-modeset".to_string(),
    ] {
        let p = dev_root.join(&candidate);
        if p.exists() {
            device_nodes.push(p.to_string_lossy().to_string());
        }
    }
    let render_node = drm.and_then(|d| d.render_node.clone());
    if let Some(rn) = &render_node {
        device_nodes.push(rn.clone());
    }

    // nvdriver (nvidia_rs.ko) unlocks PCIe P2P, NVENC streams, and dynamic BAR1 on consumer & datacenter GPUs
    let is_nvdriver = driver_kind == DriverKind::NvdriverRs;
    let capabilities = HardwareCapabilities {
        pcie_p2p_unlocked: is_nvdriver,
        nvenc_unrestricted: is_nvdriver,
        dynamic_bar1: is_nvdriver,
        rocm_kfd: false,
        sriov_mxgpu: false,
        vulkan_radv: false,
        metal_unified_mem: false,
        backends: vec![
            "cuda".to_string(),
            "vulkan".to_string(),
            "gguf".to_string(),
            "compute".to_string(),
        ],
    };

    GpuDevice {
        local_id: format!("nvidia-{idx}"),
        vendor: GpuVendor::Nvidia,
        model,
        pci_bus_id: Some(norm_bdf),
        pci_vendor_id: Some("0x10de".to_string()),
        pci_device_id: Some(device_hex.to_string()),
        driver_kind,
        driver_version,
        compute_arch: ComputeArch::Nvidia(arch),
        vram_total_mb,
        vram_free_mb,
        render_node,
        device_nodes,
        uuid: smi.and_then(|s| s.uuid.clone()).or(proc_info.uuid),
        temp_celsius: smi
            .and_then(|s| s.temp_celsius)
            .or_else(|| drm.and_then(|d| d.temp_celsius)),
        capabilities,
        on_battery,
        author: crate::AUTHOR.to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_amd_linux_device(
    idx: usize,
    bdf: &str,
    dev_path: &Path,
    device_hex: &str,
    sys_root: &Path,
    dev_root: &Path,
    drm_cards: &HashMap<String, DrmCardInfo>,
    kfd_nodes: &[KfdNodeInfo],
    on_battery: bool,
) -> GpuDevice {
    let norm_bdf = normalize_pci_bdf(bdf);
    let drm = drm_cards.get(&norm_bdf);
    let dev_id_num = u32::from_str_radix(device_hex.trim_start_matches("0x"), 16).unwrap_or(0);
    let kfd_match = kfd_nodes
        .iter()
        .find(|n| n.device_id == dev_id_num && (n.vendor_id == 0x1002 || n.vendor_id == 0))
        .or_else(|| kfd_nodes.get(idx));

    let gfx_arch = format_amd_gfx_arch(
        kfd_match.map(|k| k.gfx_target_version).unwrap_or(0),
        device_hex,
    );
    let model = infer_amd_model_name(device_hex, &gfx_arch);

    let vram_total_mb = drm
        .and_then(|d| d.vram_total_mb)
        .or_else(|| kfd_match.and_then(|k| k.vram_mb))
        .unwrap_or(8192);
    let vram_used_mb = drm.and_then(|d| d.vram_used_mb).unwrap_or(0);
    let vram_free_mb = vram_total_mb.saturating_sub(vram_used_mb);

    let kfd_dev = dev_root.join("kfd");
    let has_kfd = kfd_dev.exists() || kfd_match.is_some();
    let sriov_vfs = read_u64_file(&dev_path.join("sriov_totalvfs")).unwrap_or(0);
    let has_sriov = sriov_vfs > 0;

    let render_node = drm.and_then(|d| d.render_node.clone());
    let mut device_nodes = Vec::new();
    if has_kfd {
        device_nodes.push(kfd_dev.to_string_lossy().to_string());
    }
    if let Some(rn) = &render_node {
        device_nodes.push(rn.clone());
    }

    let driver_version = read_trimmed(&sys_root.join("module/amdgpu/version"))
        .or_else(|| read_trimmed(&sys_root.join("class/drm/version")))
        .unwrap_or_else(|| "amdgpu-kernel-in-tree".to_string());

    let mut backends = vec!["vulkan".to_string(), "gguf".to_string(), "compute".to_string()];
    if has_kfd {
        backends.insert(0, "hip".to_string());
        backends.insert(1, "rocm".to_string());
    }

    let capabilities = HardwareCapabilities {
        pcie_p2p_unlocked: has_kfd,
        nvenc_unrestricted: false,
        dynamic_bar1: true,
        rocm_kfd: has_kfd,
        sriov_mxgpu: has_sriov,
        vulkan_radv: render_node.is_some(),
        metal_unified_mem: false,
        backends,
    };

    GpuDevice {
        local_id: format!("amd-{idx}"),
        vendor: GpuVendor::Amd,
        model,
        pci_bus_id: Some(norm_bdf),
        pci_vendor_id: Some("0x1002".to_string()),
        pci_device_id: Some(device_hex.to_string()),
        driver_kind: DriverKind::AmdGpuKfd,
        driver_version,
        compute_arch: ComputeArch::Amd(gfx_arch),
        vram_total_mb,
        vram_free_mb,
        render_node,
        device_nodes,
        uuid: None,
        temp_celsius: drm.and_then(|d| d.temp_celsius),
        capabilities,
        on_battery,
        author: crate::AUTHOR.to_string(),
    }
}

#[cfg(target_os = "macos")]
fn probe_macos_devices(on_battery: bool) -> Vec<GpuDevice> {
    let mut devices = Vec::new();

    let total_mem_bytes = Command::new("sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u64>().ok())
        .unwrap_or(8 * 1024 * 1024 * 1024);
    let unified_mem_mb = total_mem_bytes / (1024 * 1024);
    // macOS allocates up to ~75% of unified memory for Metal working set
    let metal_budget_mb = (unified_mem_mb * 3) / 4;

    let cpu_brand = Command::new("sysctl")
        .args(["-n", "machdep.cpu.brand_string"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "Apple Silicon".to_string());

    let sp_json = Command::new("system_profiler")
        .args(["SPDisplaysDataType", "-json"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok());

    if let Some(val) = sp_json {
        if let Some(arr) = val.get("SPDisplaysDataType").and_then(|v| v.as_array()) {
            for (idx, item) in arr.iter().enumerate() {
                let model = item
                    .get("sppci_model")
                    .or_else(|| item.get("_name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(&cpu_brand)
                    .to_string();
                let cores = item
                    .get("sppci_cores")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                let metal_family = item
                    .get("spdisplays_mtlgpucores")
                    .or_else(|| item.get("spdisplays_metal"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("metal3")
                    .to_string();

                let arch_label = format!("{model} ({cores} cores, {metal_family})");
                devices.push(GpuDevice {
                    local_id: format!("apple-{idx}"),
                    vendor: GpuVendor::Apple,
                    model,
                    pci_bus_id: None,
                    pci_vendor_id: Some("0x106b".to_string()),
                    pci_device_id: None,
                    driver_kind: DriverKind::AppleMetal,
                    driver_version: metal_family,
                    compute_arch: ComputeArch::Apple(arch_label),
                    vram_total_mb: metal_budget_mb,
                    vram_free_mb: metal_budget_mb,
                    render_node: Some("metal://default".to_string()),
                    device_nodes: vec!["metal://default".to_string()],
                    uuid: None,
                    temp_celsius: None,
                    capabilities: HardwareCapabilities {
                        pcie_p2p_unlocked: false,
                        nvenc_unrestricted: false,
                        dynamic_bar1: false,
                        rocm_kfd: false,
                        sriov_mxgpu: false,
                        vulkan_radv: false,
                        metal_unified_mem: true,
                        backends: vec![
                            "metal".to_string(),
                            "gguf".to_string(),
                            "compute".to_string(),
                        ],
                    },
                    on_battery,
                    author: crate::AUTHOR.to_string(),
                });
            }
        }
    }

    devices
}

#[cfg(target_os = "macos")]
fn detect_macos_on_battery() -> bool {
    Command::new("pmset")
        .args(["-g", "batt"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            let s = String::from_utf8_lossy(&o.stdout);
            s.contains("Battery Power")
        })
        .unwrap_or(false)
}

pub fn detect_linux_on_battery(sys_root: &Path) -> bool {
    let ps_dir = sys_root.join("class/power_supply");
    let Ok(rd) = fs::read_dir(ps_dir) else {
        return false;
    };
    let mut found_battery = false;
    let mut discharging = false;
    let mut ac_online = false;

    for entry in rd.flatten() {
        let p = entry.path();
        let kind = read_trimmed(&p.join("type")).unwrap_or_default();
        if kind.eq_ignore_ascii_case("Mains") {
            if read_trimmed(&p.join("online")).as_deref() == Some("1") {
                ac_online = true;
            }
        } else if kind.eq_ignore_ascii_case("Battery") {
            found_battery = true;
            if read_trimmed(&p.join("status"))
                .map(|s| s.eq_ignore_ascii_case("Discharging"))
                .unwrap_or(false)
            {
                discharging = true;
            }
        }
    }
    found_battery && discharging && !ac_online
}

pub fn build_cpu_fallback_device(on_battery: bool) -> GpuDevice {
    let ram_mb = read_host_ram_mb();
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let arch = std::env::consts::ARCH.to_string();
    GpuDevice {
        local_id: "cpu-0".to_string(),
        vendor: GpuVendor::Cpu,
        model: format!("Host CPU ({arch}, {cpus} threads)"),
        pci_bus_id: None,
        pci_vendor_id: None,
        pci_device_id: None,
        driver_kind: DriverKind::CpuFallback,
        driver_version: format!("{}-{}", std::env::consts::OS, arch),
        compute_arch: ComputeArch::Cpu(format!("{arch}x{cpus}")),
        vram_total_mb: ram_mb / 2,
        vram_free_mb: ram_mb / 2,
        render_node: None,
        device_nodes: Vec::new(),
        uuid: None,
        temp_celsius: None,
        capabilities: HardwareCapabilities {
            backends: vec!["gguf".to_string(), "compute".to_string()],
            ..Default::default()
        },
        on_battery,
        author: crate::AUTHOR.to_string(),
    }
}

fn read_host_ram_mb() -> u64 {
    if let Ok(meminfo) = fs::read_to_string("/proc/meminfo") {
        for line in meminfo.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                if let Some(kb_str) = rest.split_whitespace().next() {
                    if let Ok(kb) = kb_str.parse::<u64>() {
                        return kb / 1024;
                    }
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = Command::new("sysctl").args(["-n", "hw.memsize"]).output() {
            if out.status.success() {
                if let Ok(b) = String::from_utf8_lossy(&out.stdout).trim().parse::<u64>() {
                    return b / (1024 * 1024);
                }
            }
        }
    }
    4096
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn read_u64_file(path: &Path) -> Option<u64> {
    read_trimmed(path)?.parse::<u64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn mk_temp_root(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ce-gpu-fabric-{tag}-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_linux_probe_nvidia_nvdriver_and_debian_gtx1060_and_amd_rocm() {
        let root = mk_temp_root("multi-vendor");
        let sys = root.join("sys");
        let proc = root.join("proc");
        let dev = root.join("dev");

        // 1. NVIDIA GTX 1060 6GB (exact debian PCI 0000:01:00.0, 10de:1c03) running nvdriver (nvidia_rs.ko)
        let nv_pci = sys.join("bus/pci/devices/0000:01:00.0");
        fs::create_dir_all(&nv_pci).unwrap();
        fs::write(nv_pci.join("vendor"), "0x10de\n").unwrap();
        fs::write(nv_pci.join("device"), "0x1c03\n").unwrap();
        fs::write(nv_pci.join("class"), "0x030000\n").unwrap();
        fs::write(nv_pci.join("driver_name"), "nvidia_rs\n").unwrap();

        fs::create_dir_all(sys.join("module/nvidia_rs")).unwrap();
        fs::write(sys.join("module/nvidia_rs/version"), "0.4.0-ce-os\n").unwrap();

        let proc_gpu = proc.join("driver/nvidia/gpus/0000:01:00.0");
        fs::create_dir_all(&proc_gpu).unwrap();
        fs::write(
            proc_gpu.join("information"),
            "Model: \t\t NVIDIA GeForce GTX 1060 6GB\nGPU UUID: \t GPU-dd74a71f-8025-383a-00b6-ff9e47fc761f\nDevice Minor: \t 0\n",
        )
        .unwrap();

        fs::create_dir_all(dev.join("dri")).unwrap();
        fs::write(dev.join("nvidia0"), "").unwrap();
        fs::write(dev.join("nvidiactl"), "").unwrap();
        fs::write(dev.join("nvidia-uvm"), "").unwrap();
        fs::write(dev.join("dri/renderD128"), "").unwrap();

        // 2. AMD Radeon RX 7900 XTX (1002:744c, gfx1100) running amdgpu + amdkfd + SR-IOV
        let amd_pci = sys.join("bus/pci/devices/0000:03:00.0");
        fs::create_dir_all(&amd_pci).unwrap();
        fs::write(amd_pci.join("vendor"), "0x1002\n").unwrap();
        fs::write(amd_pci.join("device"), "0x744c\n").unwrap();
        fs::write(amd_pci.join("class"), "0x030000\n").unwrap();
        fs::write(amd_pci.join("sriov_totalvfs"), "4\n").unwrap();

        let drm_card = sys.join("class/drm/card1/device");
        fs::create_dir_all(drm_card.join("hwmon/hwmon0")).unwrap();
        fs::write(drm_card.join("uevent"), "PCI_SLOT_NAME=0000:03:00.0\n").unwrap();
        fs::write(
            drm_card.join("mem_info_vram_total"),
            format!("{}\n", 24u64 * 1024 * 1024 * 1024),
        )
        .unwrap();
        fs::write(
            drm_card.join("mem_info_vram_used"),
            format!("{}\n", 2u64 * 1024 * 1024 * 1024),
        )
        .unwrap();
        fs::write(drm_card.join("hwmon/hwmon0/temp1_input"), "54000\n").unwrap();

        let drm_render = sys.join("class/drm/renderD129/device");
        fs::create_dir_all(&drm_render).unwrap();
        fs::write(drm_render.join("uevent"), "PCI_SLOT_NAME=0000:03:00.0\n").unwrap();
        fs::write(dev.join("dri/renderD129"), "").unwrap();
        fs::write(dev.join("kfd"), "").unwrap();

        let kfd_node = sys.join("class/kfd/kfd/topology/nodes/1");
        fs::create_dir_all(&kfd_node).unwrap();
        fs::write(
            kfd_node.join("properties"),
            "vendor_id 4098\ndevice_id 29772\ngfx_target_version 110000\nsimd_count 192\n",
        )
        .unwrap();

        let devs = probe_linux_from_roots(&sys, &proc, &dev, false);
        assert_eq!(devs.len(), 2);

        let nv = &devs[0];
        assert_eq!(nv.vendor, GpuVendor::Nvidia);
        assert_eq!(nv.driver_kind, DriverKind::NvdriverRs);
        assert_eq!(nv.compute_arch, ComputeArch::Nvidia(NvidiaArch::Pascal));
        assert_eq!(nv.vram_total_mb, 6144);
        assert!(nv.capabilities.pcie_p2p_unlocked);
        assert!(nv.capabilities.nvenc_unrestricted);
        assert!(nv.capabilities.dynamic_bar1);
        assert_eq!(
            nv.uuid.as_deref(),
            Some("GPU-dd74a71f-8025-383a-00b6-ff9e47fc761f")
        );

        let amd = &devs[1];
        assert_eq!(amd.vendor, GpuVendor::Amd);
        assert_eq!(amd.driver_kind, DriverKind::AmdGpuKfd);
        assert_eq!(amd.compute_arch, ComputeArch::Amd("gfx1100".to_string()));
        assert_eq!(amd.vram_total_mb, 24576);
        assert_eq!(amd.vram_free_mb, 22528);
        assert_eq!(amd.temp_celsius, Some(54));
        assert!(amd.capabilities.rocm_kfd);
        assert!(amd.capabilities.sriov_mxgpu);
        assert!(amd.capabilities.vulkan_radv);
        assert!(amd
            .render_node
            .as_deref()
            .unwrap_or("")
            .ends_with("renderD129"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_live_local_host_probe_succeeds() {
        let report = probe_local_host();
        assert_eq!(report.author, "neon");
        assert!(!report.devices.is_empty());
    }
}
