//! [neon] ce-thermald — Fundamental Pure-Rust Thermal, Battery-Safe Compute-Pause,
//! Charge-Band Longevity (40-80%), and Live Wattage Governor (`ce://thermal/governor`).
//!
//! Zero external crates, static-pie musl binary, <3 MB RSS, <=1 wakeup/sec.
//! Always running fundamentally on every ce-os laptop and ce-net machine to prevent overheating,
//! battery swelling, and sudden battery cutoffs:
//! 1. Multi-sensor hardware probing (injectable sysfs/proc roots for mock testing):
//!    - Linux: /sys/class/thermal/thermal_zone*, /sys/class/hwmon/hwmon*/temp*_input (skipping
//!      temp*_fault=1), power_supply (Mains + USB-C PD + system Battery skipping scope=Device
//!      peripherals), Intel/AMD RAPL energy_uj, hwmon power sensors, optional bounded nvidia-smi
//!      GPU temp/wattage/power-limit, ThinkPad & hwmon fans.
//!    - Virtualization detection (DMI, /proc/cpuinfo hypervisor, devicetree, container,
//!      systemd-detect-virt) so KVM/QEMU cloud VMs with 0 sensors enter VirtualizedNoSensors
//!      (admit_compute=true) while bare-metal 0-sensor hosts stay fail-closed SensorBlind.
//! 2. 6-state Thermal Hysteresis Machine (default ceiling: 75°C AC / 71°C Battery, 5°C cooldown):
//!    - Normal, Warm, Hot, Critical, SensorBlind, VirtualizedNoSensors.
//! 3. Battery-Safe Compute-Pause (`BatteryConserve`):
//!    - On AC loss or system battery discharging, NEVER initiates host power-off/shutdown/halt.
//!    - Immediately sets `admit_compute=false`, switches CPU governor to `powersave` + disables turbo,
//!      safely `SIGSTOP`s allowlisted batch compute/LLM worker PIDs scoped strictly to governed
//!      cgroup slices (`ce-compute.slice`, `ce-agent.slice`, `ce-build.slice`) using Linux
//!      `pidfd_open` + `pidfd_send_signal` with `/proc/<pid>/stat` start-time verification.
//!    - Persists frozen PIDs atomically to `/run/ce-os/thermal-frozen.json` and auto-thaws any
//!      orphaned frozen PIDs on startup/SIGTERM/panic-recovery (zero permanent T-state freezes!).
//!    - Resumes (`SIGCONT` + `admit_compute=true`) only after configurable AC-stable hysteresis
//!      (default 15s, ms precision) to survive grid flicker (e.g. Nairobi power flicker).
//! 4. Battery Longevity Charge-Band Enforcement (default 40%-80%):
//!    - Safely enforces `charge_control_{start,end}_threshold` across supported system batteries
//!      with `start < end` write ordering so plugged-in datacenter laptops never swell batteries.
//! 5. Live Wattage Governor & Telemetry (`ce://thermal/governor`):
//!    - Exports `watts_now`, `ac_online`, `battery_pct`, `battery_conserve_active`, `charge_band`,
//!      `virtualized`, and optional site `power_budget_watts` cap in atomic JSON state and
//!      blocking loopback HTTP API.

mod power;

use power::{
    apply_amd_gpu_power_caps, apply_nvidia_power_limits, enforce_charge_band,
    load_power_settings_from_network_toml, probe_nvidia_gpus, probe_power_from_sysfs,
    run_command_bounded, BatteryConserveGovernor, BatteryTransition, ChargeBandConfig,
    ChargeBandStatus, NvidiaGpuReading, PowerBudgetGovernor, PowerProbe, RaplTracker,
    DEFAULT_AC_STABLE_HYSTERESIS_SECS, DEFAULT_CHARGE_END_PCT, DEFAULT_CHARGE_START_PCT,
    MAX_AC_STABLE_HYSTERESIS_SECS, MIN_AC_STABLE_HYSTERESIS_SECS, MIN_POWER_BUDGET_WATTS,
};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const DEFAULT_CEILING_AC_C: i32 = 75;
const BATTERY_OFFSET_C: i32 = 4;
const HYSTERESIS_C: i32 = 5;
const MIN_CEILING_C: i32 = 50;
const MAX_CEILING_C: i32 = 90;
const SENSOR_BLIND_AFTER_SECS: u64 = 10;
const CHARGE_BAND_REENFORCE_SECS: u64 = 60;
const NVIDIA_POLL_INTERVAL_SECS: u64 = 3;

const DEFAULT_FROZEN_STATE_PATH: &str = "/run/ce-os/thermal-frozen.json";

/// Governed cgroup v2 slices eligible for batch worker `SIGSTOP`/`SIGCONT` pausing.
/// Interactive desktop/user terminal shells (`user-*.slice`, `session-*.scope`) and system
/// services (`system.slice`) are NEVER frozen.
const GOVERNED_CGROUP_SLICES: &[&str] = &[
    "ce-compute.slice",
    "ce-agent.slice",
    "ce-build.slice",
];

/// Strict allowlist of batch compute / compiler / local LLM worker process names eligible for
/// safe SIGSTOP/SIGCONT pausing (AND strictly inside GOVERNED_CGROUP_SLICES!).
const THROTTLABLE_WORKERS: &[&str] = &[
    "llama-server",
    "llama-cli",
    "llama-bench",
    "ollama",
    "whisper-cli",
    "vllm",
    "cargo",
    "rustc",
    "cc1",
    "cc1plus",
    "clang",
    "clang++",
    "ld",
    "ld.lld",
    "lld",
    "ffmpeg",
    "mksquashfs",
    "zig",
];

/// Hard-protected OS, security, remote-access, comms, and desktop/UI processes NEVER touched by SIGSTOP.
const PROTECTED_PROCS: &[&str] = &[
    "systemd",
    "systemd-journald",
    "systemd-logind",
    "init",
    "kthreadd",
    "sshd",
    "ce-thermald",
    "ce-comms",
    "ce-market",
    "ce-ota",
    "ce-installer",
    "ce-reverse-access",
    "ce-scale",
    "ce-door",
    "cell-registry",
    "NetworkManager",
    "wpa_supplicant",
    "lightdm",
    "greetd",
    "Xorg",
    "Xwayland",
    "xfwm4",
    "xfce4-session",
    "xfce4-panel",
    "xfdesktop",
    "xfsettingsd",
    "ce-wayland-shell",
    "dbus-daemon",
    "dbus-broker",
    "polkitd",
    "pulseaudio",
    "pipewire",
    "pipewire-pulse",
    "wireplumber",
];

static SHUTDOWN_FLAG: AtomicBool = AtomicBool::new(false);
static NON_ROOT_WARNED: AtomicBool = AtomicBool::new(false);
static STATE_WRITE_WARNED: AtomicBool = AtomicBool::new(false);

pub const ESRCH_ERRNO: i32 = 3;
#[cfg(target_os = "linux")]
const ENOSYS_ERRNO: i32 = 38;
#[cfg(target_os = "linux")]
const SYS_PIDFD_SEND_SIGNAL: isize = 424;
#[cfg(target_os = "linux")]
const SYS_PIDFD_OPEN: isize = 434;

#[cfg(target_os = "linux")]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
    fn syscall(num: isize, ...) -> isize;
    fn close(fd: i32) -> i32;
    fn geteuid() -> u32;
}

#[cfg(unix)]
extern "C" {
    fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
}

#[cfg(unix)]
const SIGINT: i32 = 2;
#[cfg(unix)]
const SIGTERM: i32 = 15;
pub const SIGCONT: i32 = 18;
pub const SIGSTOP: i32 = 19;

#[cfg(unix)]
extern "C" fn handle_shutdown_signal(_sig: i32) {
    SHUTDOWN_FLAG.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
fn install_signal_handlers() {
    unsafe {
        signal(SIGTERM, handle_shutdown_signal);
        signal(SIGINT, handle_shutdown_signal);
    }
}

#[cfg(not(unix))]
fn install_signal_handlers() {}

/// Race-free Linux signaling via `pidfd_open` + `/proc/<pid>/stat` (+ cgroup) verification +
/// `pidfd_send_signal`, closing the PID-reuse TOCTOU window completely.
/// Gracefully falls back to verified `kill()` if kernel < 5.3 returns `ENOSYS`.
#[cfg(target_os = "linux")]
fn signal_pid_verified_linux(
    proc_root: &Path,
    pid: i32,
    sig: i32,
    expected_start: u64,
    require_governed_cgroup: bool,
) -> Result<(), i32> {
    let pidfd = unsafe { syscall(SYS_PIDFD_OPEN, pid as isize, 0isize) as i32 };
    if pidfd >= 0 {
        // Pinning `pidfd` guarantees the kernel `struct pid` cannot be silently recycled!
        let verified = verify_pid_identity(proc_root, pid, expected_start, require_governed_cgroup);
        if !verified {
            unsafe {
                close(pidfd);
            }
            return Err(ESRCH_ERRNO);
        }
        let rc = unsafe {
            syscall(
                SYS_PIDFD_SEND_SIGNAL,
                pidfd as isize,
                sig as isize,
                std::ptr::null::<u8>(),
                0isize,
            )
        };
        let err = if rc == 0 {
            0
        } else {
            std::io::Error::last_os_error().raw_os_error().unwrap_or(1)
        };
        unsafe {
            close(pidfd);
        }
        return if rc == 0 { Ok(()) } else { Err(err) };
    }

    let open_err = std::io::Error::last_os_error().raw_os_error().unwrap_or(1);
    if open_err != ENOSYS_ERRNO {
        return Err(open_err);
    }

    // Kernel < 5.3 fallback: verify before & after `kill()`.
    if !verify_pid_identity(proc_root, pid, expected_start, require_governed_cgroup) {
        return Err(ESRCH_ERRNO);
    }
    let rc = unsafe { kill(pid, sig) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(1));
    }
    if sig == SIGSTOP
        && !verify_pid_identity(proc_root, pid, expected_start, require_governed_cgroup)
    {
        unsafe {
            let _ = kill(pid, SIGCONT);
        }
        return Err(ESRCH_ERRNO);
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn signal_pid_verified_linux(
    _proc_root: &Path,
    _pid: i32,
    _sig: i32,
    _expected_start: u64,
    _require_governed_cgroup: bool,
) -> Result<(), i32> {
    Err(ESRCH_ERRNO)
}

fn verify_pid_identity(
    proc_root: &Path,
    pid: i32,
    expected_start: u64,
    require_governed_cgroup: bool,
) -> bool {
    let pdir = proc_root.join(pid.to_string());
    let Ok(stat) = fs::read_to_string(pdir.join("stat")) else {
        return false;
    };
    let Some((comm, actual_start)) = parse_proc_stat(&stat) else {
        return false;
    };
    if actual_start != expected_start || is_protected_process(&comm) {
        return false;
    }
    if require_governed_cgroup {
        if !is_throttlable_worker(&comm) {
            return false;
        }
        let Ok(cg) = fs::read_to_string(pdir.join("cgroup")) else {
            return false;
        };
        if !is_in_governed_cgroup(&cg) {
            return false;
        }
    }
    true
}

/// Checks whether `/proc/<pid>/cgroup` places the process inside one of the governed
/// compute/agent/build systemd slices (`ce-compute.slice`, `ce-agent.slice`, `ce-build.slice`).
pub fn is_in_governed_cgroup(cgroup_text: &str) -> bool {
    cgroup_text.lines().any(|line| {
        GOVERNED_CGROUP_SLICES
            .iter()
            .any(|slice| line.contains(slice))
    })
}

/// Serializes frozen `(pid, starttime)` entries to deterministic JSON for `/run/ce-os/thermal-frozen.json`.
pub fn serialize_frozen_pids(map: &HashMap<i32, u64>) -> String {
    let mut pairs: Vec<(i32, u64)> = map.iter().map(|(&p, &s)| (p, s)).collect();
    pairs.sort_by_key(|&(p, _)| p);
    let items: Vec<String> = pairs
        .into_iter()
        .map(|(p, s)| format!("{{\"pid\":{},\"starttime\":{}}}", p, s))
        .collect();
    format!("{{\"version\":1,\"pids\":[{}]}}", items.join(","))
}

/// Parses `(pid, starttime)` entries from `/run/ce-os/thermal-frozen.json` (zero-crate parser).
pub fn parse_frozen_pids(json: &str) -> Vec<(i32, u64)> {
    let mut out = Vec::new();
    let mut rest = json;
    while let Some(pos) = rest.find("\"pid\"") {
        rest = &rest[pos + 5..];
        let Some(colon) = rest.find(':') else {
            break;
        };
        let after_colon = rest[colon + 1..].trim_start();
        let pid_digits: String = after_colon
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '-')
            .collect();
        let Ok(pid) = pid_digits.parse::<i32>() else {
            continue;
        };
        let Some(st_pos) = rest.find("\"starttime\"") else {
            break;
        };
        let after_st = &rest[st_pos + 11..];
        let Some(st_colon) = after_st.find(':') else {
            break;
        };
        let st_val = after_st[st_colon + 1..].trim_start();
        let st_digits: String = st_val.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(starttime) = st_digits.parse::<u64>() {
            if pid > 1 {
                out.push((pid, starttime));
            }
        }
        rest = after_st;
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmPolicy {
    Auto,
    Passthrough,
    FailClosed,
}

impl VmPolicy {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(VmPolicy::Auto),
            "passthrough" => Some(VmPolicy::Passthrough),
            "fail-closed" | "fail_closed" | "failclosed" => Some(VmPolicy::FailClosed),
            _ => None,
        }
    }
}

/// Detects virtualized/cloud VM or container environments from injectable `sysfs_root` & `proc_root`.
/// Returns `Some(kind)` (e.g. `"kvm"`, `"qemu"`, `"hetzner-vm"`, `"vmware"`, `"container"`) when virtualized.
pub fn detect_virtualization(sysfs_root: &Path, proc_root: &Path) -> Option<String> {
    const DMI_FILES: &[&str] = &[
        "class/dmi/id/sys_vendor",
        "class/dmi/id/product_name",
        "class/dmi/id/board_vendor",
        "class/dmi/id/bios_vendor",
    ];
    let mut dmi_combined = String::new();
    for rel in DMI_FILES {
        if let Ok(val) = fs::read_to_string(sysfs_root.join(rel)) {
            let t = val.trim().to_ascii_lowercase();
            if !t.is_empty() {
                dmi_combined.push(' ');
                dmi_combined.push_str(&t);
            }
        }
    }
    let dmi_hints: &[(&str, &str)] = &[
        ("qemu", "qemu"),
        ("kvm", "kvm"),
        ("hetzner", "kvm"),
        ("vserver", "kvm"),
        ("vmware", "vmware"),
        ("virtualbox", "oracle"),
        ("innotek", "oracle"),
        ("xen", "xen"),
        ("amazon ec2", "amazon"),
        ("google compute engine", "google"),
        ("virtual machine", "microsoft"),
        ("hyper-v", "microsoft"),
        ("bochs", "bochs"),
        ("parallels", "parallels"),
        ("bhyve", "bhyve"),
        ("openstack", "openstack"),
        ("digitalocean", "kvm"),
        ("proxmox", "kvm"),
        ("nutanix", "kvm"),
        ("apple virtualization", "apple"),
    ];
    for (needle, kind) in dmi_hints {
        if dmi_combined.contains(needle) {
            return Some((*kind).to_string());
        }
    }

    // Check /sys/hypervisor/type
    if let Ok(ht) = fs::read_to_string(sysfs_root.join("hypervisor/type")) {
        let t = ht.trim().to_ascii_lowercase();
        if !t.is_empty() {
            return Some(t);
        }
    }

    // Check ARM64 devicetree hypervisor / qemu compatible
    if let Ok(compat) = fs::read_to_string(sysfs_root.join("firmware/devicetree/base/compatible")) {
        let low = compat.to_ascii_lowercase();
        if low.contains("linux,dummy-virt") || low.contains("qemu") || low.contains("kvm") {
            return Some("kvm".to_string());
        }
    }

    // Check /proc/cpuinfo for x86 `hypervisor` flag or QEMU/KVM model
    if let Ok(cpuinfo) = fs::read_to_string(proc_root.join("cpuinfo")) {
        for line in cpuinfo.lines() {
            let low = line.to_ascii_lowercase();
            if low.starts_with("flags") && low.split_whitespace().any(|w| w == "hypervisor") {
                return Some("hypervisor".to_string());
            }
            if low.starts_with("model name")
                && (low.contains("qemu") || low.contains("kvm") || low.contains("virtual"))
            {
                return Some("kvm".to_string());
            }
        }
    }

    // Only check host-global container markers / systemd-detect-virt when probing real /sys
    if sysfs_root == Path::new("/sys") {
        if Path::new("/.dockerenv").exists() || Path::new("/run/.containerenv").exists() {
            return Some("container".to_string());
        }
        if let Ok(c) = fs::read_to_string("/run/systemd/container") {
            let t = c.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
        if let Some(out) =
            run_command_bounded("systemd-detect-virt", &[], Duration::from_millis(500))
        {
            let t = out.trim().to_ascii_lowercase();
            if !t.is_empty() && t != "none" {
                return Some(t);
            }
        }
    }

    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThermalLevel {
    Normal,
    Warm,
    Hot,
    Critical,
    SensorBlind,
    VirtualizedNoSensors,
}

impl ThermalLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            ThermalLevel::Normal => "normal",
            ThermalLevel::Warm => "warm",
            ThermalLevel::Hot => "hot",
            ThermalLevel::Critical => "critical",
            ThermalLevel::SensorBlind => "sensor_blind",
            ThermalLevel::VirtualizedNoSensors => "virtualized_no_sensors",
        }
    }

    pub fn admit_compute(&self) -> bool {
        matches!(
            self,
            ThermalLevel::Normal | ThermalLevel::Warm | ThermalLevel::VirtualizedNoSensors
        )
    }

    pub fn compute_cpu_quota_pct(&self) -> u32 {
        match self {
            ThermalLevel::Normal | ThermalLevel::VirtualizedNoSensors => 100,
            ThermalLevel::Warm => 65,
            ThermalLevel::Hot => 35,
            ThermalLevel::Critical => 15,
            ThermalLevel::SensorBlind => 60,
        }
    }

    pub fn freq_cap_pct(&self) -> u32 {
        match self {
            ThermalLevel::Normal | ThermalLevel::VirtualizedNoSensors => 100,
            ThermalLevel::Warm => 85,
            ThermalLevel::Hot => 65,
            ThermalLevel::Critical => 45,
            ThermalLevel::SensorBlind => 75,
        }
    }

    pub fn disable_turbo(&self) -> bool {
        !matches!(
            self,
            ThermalLevel::Normal | ThermalLevel::VirtualizedNoSensors
        )
    }

    pub fn freeze_batch_workers(&self) -> bool {
        matches!(self, ThermalLevel::Hot | ThermalLevel::Critical)
    }

    pub fn poll_interval_secs(&self) -> u64 {
        match self {
            ThermalLevel::Normal | ThermalLevel::VirtualizedNoSensors => 2,
            _ => 1,
        }
    }
}

/// Combined policy from thermal hysteresis, BatteryConserve, and site wattage cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectivePolicy {
    pub thermal_level: ThermalLevel,
    pub battery_conserve_active: bool,
    pub power_budget_exceeded: bool,
    pub power_budget_severe: bool,
    pub admit_compute: bool,
    pub freeze_batch_workers: bool,
    pub disable_turbo: bool,
    pub force_powersave: bool,
    pub compute_cpu_quota_pct: u32,
    pub freq_cap_pct: u32,
}

impl EffectivePolicy {
    pub fn poll_interval_secs(&self) -> u64 {
        if self.battery_conserve_active || self.power_budget_exceeded {
            1
        } else {
            self.thermal_level.poll_interval_secs()
        }
    }
}

/// Pure function combining thermal level, BatteryConserve, and site wattage budget.
pub fn compute_effective_policy(
    level: ThermalLevel,
    battery_conserve_active: bool,
    power_budget_exceeded: bool,
    power_budget_severe: bool,
) -> EffectivePolicy {
    let admit_compute = level.admit_compute() && !battery_conserve_active && !power_budget_exceeded;
    let freeze_batch_workers =
        level.freeze_batch_workers() || battery_conserve_active || power_budget_severe;
    let disable_turbo =
        level.disable_turbo() || battery_conserve_active || power_budget_exceeded;
    let force_powersave = !matches!(
        level,
        ThermalLevel::Normal | ThermalLevel::VirtualizedNoSensors
    ) || battery_conserve_active
        || power_budget_exceeded;

    let mut compute_cpu_quota_pct = level.compute_cpu_quota_pct();
    if battery_conserve_active {
        compute_cpu_quota_pct = compute_cpu_quota_pct.min(25);
    }
    if power_budget_exceeded {
        compute_cpu_quota_pct = compute_cpu_quota_pct.min(if power_budget_severe { 25 } else { 50 });
    }

    let mut freq_cap_pct = level.freq_cap_pct();
    if battery_conserve_active {
        freq_cap_pct = freq_cap_pct.min(70);
    }
    if power_budget_exceeded {
        freq_cap_pct = freq_cap_pct.min(if power_budget_severe { 55 } else { 70 });
    }

    EffectivePolicy {
        thermal_level: level,
        battery_conserve_active,
        power_budget_exceeded,
        power_budget_severe,
        admit_compute,
        freeze_batch_workers,
        disable_turbo,
        force_powersave,
        compute_cpu_quota_pct,
        freq_cap_pct,
    }
}

#[derive(Clone, Debug)]
pub struct SensorReading {
    pub name: String,
    pub temp_c: f64,
}

#[derive(Clone, Debug)]
pub struct HardwareProbe {
    pub sensors: Vec<SensorReading>,
    pub max_temp_c: Option<f64>,
    pub on_battery: bool,
    pub ac_online: bool,
    pub battery_discharging: bool,
    pub battery_pct: Option<u8>,
    pub watts_now: Option<f64>,
    pub charge_band: ChargeBandStatus,
    pub fan_rpm: Option<u32>,
    pub nvidia_gpus: Vec<NvidiaGpuReading>,
}

#[derive(Clone, Debug)]
pub struct ThermalConfig {
    pub ceiling_ac_c: i32,
    pub ac_stable_hysteresis_secs: u64,
    pub charge_band: ChargeBandConfig,
    pub power_budget_watts: Option<f64>,
    pub vm_policy: VmPolicy,
    pub sysfs_root: PathBuf,
    pub proc_root: PathBuf,
    pub cgroup_root: PathBuf,
    pub state_path: PathBuf,
    pub backup_state_path: PathBuf,
    pub frozen_state_path: PathBuf,
    pub state_path_explicit: bool,
    pub port_file: PathBuf,
    pub dry_run: bool,
}

impl Default for ThermalConfig {
    fn default() -> Self {
        let pset = load_power_settings_from_network_toml();
        let charge_band = ChargeBandConfig::new(
            pset.charge_start_pct.unwrap_or(DEFAULT_CHARGE_START_PCT),
            pset.charge_end_pct.unwrap_or(DEFAULT_CHARGE_END_PCT),
        );
        let env_budget = std::env::var("CE_POWER_BUDGET_WATTS")
            .ok()
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|w| w.is_finite() && *w >= MIN_POWER_BUDGET_WATTS);
        let vm_policy = pset
            .vm_policy
            .as_deref()
            .and_then(VmPolicy::parse)
            .unwrap_or(VmPolicy::Auto);
        Self {
            ceiling_ac_c: load_ceiling_from_network_toml().unwrap_or(DEFAULT_CEILING_AC_C),
            ac_stable_hysteresis_secs: pset
                .ac_stable_hysteresis_secs
                .unwrap_or(DEFAULT_AC_STABLE_HYSTERESIS_SECS),
            charge_band,
            power_budget_watts: env_budget.or(pset.power_budget_watts),
            vm_policy,
            sysfs_root: PathBuf::from("/sys"),
            proc_root: PathBuf::from("/proc"),
            cgroup_root: PathBuf::from("/sys/fs/cgroup"),
            state_path: PathBuf::from("/run/ce-os/thermal-state.json"),
            backup_state_path: PathBuf::from("/var/lib/ce-os/thermal-state.json"),
            frozen_state_path: PathBuf::from(DEFAULT_FROZEN_STATE_PATH),
            state_path_explicit: false,
            port_file: PathBuf::from("/run/ce-os/thermal.port"),
            dry_run: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ThermalSnapshot {
    pub version: &'static str,
    pub level: ThermalLevel,
    pub max_temp_c: Option<f64>,
    pub effective_ceiling_c: i32,
    pub virtualized: bool,
    pub virt_kind: Option<String>,
    pub host_managed_thermal: bool,
    pub on_battery: bool,
    pub ac_online: bool,
    pub battery_discharging: bool,
    pub battery_pct: Option<u8>,
    pub battery_conserve_active: bool,
    pub ac_stable_secs: u64,
    pub ac_stable_hysteresis_secs: u64,
    pub watts_now: Option<f64>,
    pub power_budget_watts: Option<f64>,
    pub power_budget_exceeded: bool,
    pub charge_band: ChargeBandStatus,
    pub fan_rpm: Option<u32>,
    pub admit_compute: bool,
    pub compute_cpu_quota_pct: u32,
    pub freq_cap_pct: u32,
    pub turbo_disabled: bool,
    pub frozen_pids: usize,
    pub sensors: Vec<SensorReading>,
    pub actions_taken: Vec<String>,
    pub updated_unix: u64,
    pub uptime_s: u64,
}

/// Pure, unit-testable hysteresis state machine (bare-metal default wrapper).
pub fn compute_next_level(
    prev: ThermalLevel,
    max_temp_c: Option<f64>,
    ceiling_ac_c: i32,
    on_battery: bool,
    sensor_missing_secs: u64,
) -> (ThermalLevel, i32) {
    compute_next_level_with_virt(
        prev,
        max_temp_c,
        ceiling_ac_c,
        on_battery,
        sensor_missing_secs,
        false,
        VmPolicy::Auto,
        false,
    )
}

/// Pure, virtualization-aware thermal hysteresis state machine.
///
/// - On virtualized guests (`virtualized == true`) under `VmPolicy::Auto` (or any host under
///   `VmPolicy::Passthrough`), 0 hardware sensors enters `VirtualizedNoSensors` (`admit_compute=true`).
/// - On bare-metal (or `VmPolicy::FailClosed`), 0 hardware sensors enters `SensorBlind`
///   (`admit_compute=false`) immediately in `probe` mode (`is_probe == true`) or after
///   `SENSOR_BLIND_AFTER_SECS` (10s) in daemon mode.
/// - Whenever real sensors (including GPU sensors on cloud GPU VMs) report temperatures, full
///   thermal hysteresis governs normally even on virtualized hosts!
#[allow(clippy::too_many_arguments)]
pub fn compute_next_level_with_virt(
    prev: ThermalLevel,
    max_temp_c: Option<f64>,
    ceiling_ac_c: i32,
    on_battery: bool,
    sensor_missing_secs: u64,
    virtualized: bool,
    vm_policy: VmPolicy,
    is_probe: bool,
) -> (ThermalLevel, i32) {
    let clamped_ac = ceiling_ac_c.clamp(MIN_CEILING_C, MAX_CEILING_C);
    let eff_ceiling = if on_battery {
        (clamped_ac - BATTERY_OFFSET_C).max(MIN_CEILING_C)
    } else {
        clamped_ac
    };

    let Some(t) = max_temp_c else {
        let vm_passthrough = match vm_policy {
            VmPolicy::Passthrough => true,
            VmPolicy::Auto => virtualized,
            VmPolicy::FailClosed => false,
        };
        if vm_passthrough {
            return (ThermalLevel::VirtualizedNoSensors, eff_ceiling);
        }
        if is_probe || sensor_missing_secs >= SENSOR_BLIND_AFTER_SECS {
            return (ThermalLevel::SensorBlind, eff_ceiling);
        }
        // Hold previous safe state during brief transient read glitch
        return (prev, eff_ceiling);
    };

    let warm_enter = (eff_ceiling - 10) as f64;
    let hot_enter = (eff_ceiling - 3) as f64;
    let crit_enter = (eff_ceiling + 5) as f64;
    let h = HYSTERESIS_C as f64;

    if t >= crit_enter {
        return (ThermalLevel::Critical, eff_ceiling);
    }
    if t >= hot_enter {
        if prev == ThermalLevel::Critical && t >= crit_enter - h {
            return (ThermalLevel::Critical, eff_ceiling);
        }
        return (ThermalLevel::Hot, eff_ceiling);
    }
    if t >= warm_enter {
        if prev == ThermalLevel::Critical && t >= crit_enter - h {
            return (ThermalLevel::Critical, eff_ceiling);
        }
        if matches!(prev, ThermalLevel::Hot | ThermalLevel::Critical) && t >= hot_enter - h {
            return (ThermalLevel::Hot, eff_ceiling);
        }
        return (ThermalLevel::Warm, eff_ceiling);
    }

    match prev {
        ThermalLevel::Critical => {
            if t >= crit_enter - h {
                (ThermalLevel::Critical, eff_ceiling)
            } else if t >= hot_enter - h {
                (ThermalLevel::Hot, eff_ceiling)
            } else if t >= warm_enter - h {
                (ThermalLevel::Warm, eff_ceiling)
            } else {
                (ThermalLevel::Normal, eff_ceiling)
            }
        }
        ThermalLevel::Hot => {
            if t >= hot_enter - h {
                (ThermalLevel::Hot, eff_ceiling)
            } else if t >= warm_enter - h {
                (ThermalLevel::Warm, eff_ceiling)
            } else {
                (ThermalLevel::Normal, eff_ceiling)
            }
        }
        ThermalLevel::Warm => {
            if t >= warm_enter - h {
                (ThermalLevel::Warm, eff_ceiling)
            } else {
                (ThermalLevel::Normal, eff_ceiling)
            }
        }
        ThermalLevel::Normal
        | ThermalLevel::SensorBlind
        | ThermalLevel::VirtualizedNoSensors => (ThermalLevel::Normal, eff_ceiling),
    }
}

pub fn load_ceiling_from_network_toml() -> Option<i32> {
    let text = fs::read_to_string("/etc/ce-os/network.toml").ok()?;
    parse_ceiling_toml(&text)
}

pub fn parse_ceiling_toml(text: &str) -> Option<i32> {
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == "max_temp_celsius" {
                if let Ok(val) = v.trim().parse::<i32>() {
                    return Some(val.clamp(MIN_CEILING_C, MAX_CEILING_C));
                }
            }
        }
    }
    None
}

fn comm_matches_name(comm: &str, candidate: &str) -> bool {
    let c = comm.trim();
    if c.is_empty() {
        return false;
    }
    c == candidate || (candidate.len() > 15 && c == &candidate[..15])
}

pub fn is_protected_process(comm: &str) -> bool {
    PROTECTED_PROCS.iter().any(|&p| comm_matches_name(comm, p))
}

pub fn is_throttlable_worker(comm: &str) -> bool {
    if is_protected_process(comm) {
        return false;
    }
    THROTTLABLE_WORKERS
        .iter()
        .any(|&w| comm_matches_name(comm, w))
}

/// Parses Linux /proc/<pid>/stat safely even when comm contains spaces or parentheses.
/// Returns (comm, starttime_jiffies).
pub fn parse_proc_stat(stat_text: &str) -> Option<(String, u64)> {
    let open = stat_text.find('(')?;
    let close = stat_text.rfind(')')?;
    if close <= open {
        return None;
    }
    let comm = stat_text[open + 1..close].to_string();
    let rest = stat_text[close + 1..].trim();
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let starttime = fields.get(19)?.parse::<u64>().ok()?;
    Some((comm, starttime))
}

/// Probes sensors, fans, AC/battery state, wattage, optional NVIDIA GPUs, and charge-band thresholds
/// from an injectable Linux sysfs root (`/sys` in production, temp dir in mock-sysfs tests).
pub fn probe_hardware_from_sysfs(
    sysfs_root: &Path,
    charge_cfg: ChargeBandConfig,
    rapl: &mut RaplTracker,
    now_secs: f64,
    nvidia_gpus: Vec<NvidiaGpuReading>,
) -> HardwareProbe {
    let mut sensors = Vec::new();

    // 1. <sysfs>/class/thermal/thermal_zone*/temp
    if let Ok(entries) = fs::read_dir(sysfs_root.join("class/thermal")) {
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let sname = fname.to_string_lossy();
            if !sname.starts_with("thermal_zone") {
                continue;
            }
            let dir = entry.path();
            if let Ok(raw) = fs::read_to_string(dir.join("temp")) {
                if let Ok(milli) = raw.trim().parse::<i64>() {
                    let c = (milli as f64) / 1000.0;
                    if (5.0..=125.0).contains(&c) {
                        let kind = fs::read_to_string(dir.join("type"))
                            .unwrap_or_else(|_| sname.to_string())
                            .trim()
                            .to_string();
                        sensors.push(SensorReading {
                            name: format!("{}:{}", sname, kind),
                            temp_c: c,
                        });
                    }
                }
            }
        }
    }

    // 2. <sysfs>/class/hwmon/hwmon*/temp*_input (skipping temp*_fault == 1)
    let mut fan_rpm: Option<u32> = None;
    if let Ok(entries) = fs::read_dir(sysfs_root.join("class/hwmon")) {
        for entry in entries.flatten() {
            let dir = entry.path();
            let chip = fs::read_to_string(dir.join("name"))
                .unwrap_or_else(|_| entry.file_name().to_string_lossy().to_string())
                .trim()
                .to_string();
            if let Ok(files) = fs::read_dir(&dir) {
                for f in files.flatten() {
                    let fnm = f.file_name().to_string_lossy().to_string();
                    if fnm.starts_with("temp") && fnm.ends_with("_input") {
                        let stem = fnm.trim_end_matches("_input");
                        if let Ok(fault) = fs::read_to_string(dir.join(format!("{}_fault", stem))) {
                            if fault.trim() == "1" {
                                continue;
                            }
                        }
                        if let Ok(raw) = fs::read_to_string(f.path()) {
                            if let Ok(milli) = raw.trim().parse::<i64>() {
                                let c = (milli as f64) / 1000.0;
                                if (5.0..=125.0).contains(&c) {
                                    let label =
                                        fs::read_to_string(dir.join(format!("{}_label", stem)))
                                            .map(|s| s.trim().to_string())
                                            .unwrap_or_else(|_| stem.to_string());
                                    sensors.push(SensorReading {
                                        name: format!("hwmon:{}:{}", chip, label),
                                        temp_c: c,
                                    });
                                }
                            }
                        }
                    } else if fnm.starts_with("fan") && fnm.ends_with("_input") {
                        if let Ok(raw) = fs::read_to_string(f.path()) {
                            if let Ok(rpm) = raw.trim().parse::<u32>() {
                                fan_rpm = Some(fan_rpm.map_or(rpm, |prev| prev.max(rpm)));
                            }
                        }
                    }
                }
            }
        }
    }

    // 3. Proprietary NVIDIA GPU temperatures & discrete wattage
    let mut nvidia_watts = 0.0f64;
    for g in &nvidia_gpus {
        sensors.push(SensorReading {
            name: format!("nvidia:gpu{}", g.index),
            temp_c: g.temp_c,
        });
        if let Some(w) = g.power_draw_w {
            nvidia_watts += w;
        }
    }

    // 4. ThinkPad /proc/acpi/ibm/fan fallback (only on real /sys)
    if fan_rpm.is_none() && sysfs_root == Path::new("/sys") {
        if let Ok(txt) = fs::read_to_string("/proc/acpi/ibm/fan") {
            for line in txt.lines() {
                if let Some(rest) = line.strip_prefix("speed:") {
                    if let Ok(rpm) = rest.trim().parse::<u32>() {
                        fan_rpm = Some(rpm);
                    }
                }
            }
        }
    }

    // 5. Power supply (Mains + USB-C PD + system Battery + Wattage + Charge-Band)
    let p: PowerProbe =
        probe_power_from_sysfs(sysfs_root, charge_cfg, rapl, now_secs, nvidia_watts);

    let max_temp_c = sensors
        .iter()
        .map(|s| s.temp_c)
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |m| m.max(v))));

    HardwareProbe {
        sensors,
        max_temp_c,
        on_battery: p.on_battery,
        ac_online: p.ac_online,
        battery_discharging: p.battery_discharging,
        battery_pct: p.battery_pct,
        watts_now: p.watts_now,
        charge_band: p.charge_band,
        fan_rpm,
        nvidia_gpus,
    }
}

#[cfg(target_os = "linux")]
pub fn probe_hardware(
    sysfs_root: &Path,
    charge_cfg: ChargeBandConfig,
    rapl: &mut RaplTracker,
    now_secs: f64,
    nvidia_gpus: Vec<NvidiaGpuReading>,
) -> HardwareProbe {
    probe_hardware_from_sysfs(sysfs_root, charge_cfg, rapl, now_secs, nvidia_gpus)
}

#[cfg(target_os = "macos")]
pub fn probe_hardware(
    sysfs_root: &Path,
    charge_cfg: ChargeBandConfig,
    rapl: &mut RaplTracker,
    now_secs: f64,
    nvidia_gpus: Vec<NvidiaGpuReading>,
) -> HardwareProbe {
    if sysfs_root != Path::new("/sys") {
        return probe_hardware_from_sysfs(sysfs_root, charge_cfg, rapl, now_secs, nvidia_gpus);
    }
    let mut sensors = Vec::new();
    let mut on_battery = false;
    let mut battery_pct = None;

    if let Ok(out) = Command::new("pmset").args(["-g", "batt"]).output() {
        let s = String::from_utf8_lossy(&out.stdout);
        if s.contains("Battery Power") {
            on_battery = true;
        }
        for tok in s.split_whitespace() {
            if let Some(pct_s) = tok.strip_suffix("%;") {
                if let Ok(v) = pct_s.parse::<u8>() {
                    battery_pct = Some(v.min(100));
                }
            }
        }
    }

    if let Ok(out) = Command::new("pmset").args(["-g", "therm"]).output() {
        let s = String::from_utf8_lossy(&out.stdout);
        for line in s.lines() {
            if line.contains("CPU_Speed_Limit") {
                if let Some((_, val)) = line.split_once('=') {
                    if let Ok(limit) = val.trim().parse::<f64>() {
                        let eq_c = if limit >= 100.0 {
                            52.0
                        } else {
                            (70.0 + (100.0 - limit) * 0.45).min(95.0)
                        };
                        sensors.push(SensorReading {
                            name: "macos:CPU_Speed_Limit_equiv".to_string(),
                            temp_c: eq_c,
                        });
                    }
                }
            } else if line.contains("Thermal_Warning_Level") {
                if let Some((_, val)) = line.split_once('=') {
                    if let Ok(lvl) = val.trim().parse::<f64>() {
                        let eq_c = (55.0 + lvl * 0.4).min(95.0);
                        sensors.push(SensorReading {
                            name: "macos:Thermal_Warning_Level".to_string(),
                            temp_c: eq_c,
                        });
                    }
                }
            }
        }
        if sensors.is_empty() && s.contains("No thermal warning level has been recorded") {
            sensors.push(SensorReading {
                name: "macos:apple_silicon_nominal".to_string(),
                temp_c: 48.0,
            });
        }
    }

    let max_temp_c = sensors
        .iter()
        .map(|s| s.temp_c)
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |m| m.max(v))));

    HardwareProbe {
        sensors,
        max_temp_c,
        on_battery,
        ac_online: !on_battery,
        battery_discharging: on_battery,
        battery_pct,
        watts_now: None,
        charge_band: ChargeBandStatus::unsupported(charge_cfg),
        fan_rpm: None,
        nvidia_gpus: Vec::new(),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn probe_hardware(
    sysfs_root: &Path,
    charge_cfg: ChargeBandConfig,
    rapl: &mut RaplTracker,
    now_secs: f64,
    nvidia_gpus: Vec<NvidiaGpuReading>,
) -> HardwareProbe {
    probe_hardware_from_sysfs(sysfs_root, charge_cfg, rapl, now_secs, nvidia_gpus)
}

type SignalFn = fn(&Path, i32, i32, u64, bool) -> Result<(), i32>;

/// Manages kernel cpufreq, cgroup v2 quotas, GPU power limits, fan curves, and persistent
/// cgroup-scoped, pidfd + start-time verified process freeze/thaw.
/// Never triggers host power-off/shutdown/halt under any condition.
pub struct ThrottleEnforcer {
    dry_run: bool,
    sysfs_root: PathBuf,
    proc_root: PathBuf,
    cgroup_root: PathBuf,
    frozen_state_path: PathBuf,
    signal_fn: SignalFn,
    last_applied: Option<EffectivePolicy>,
    cpu_controls_dirty: bool,
    gpu_power_dirty: bool,
    frozen_pids: HashMap<i32, u64>, // pid -> /proc/<pid>/stat starttime
    orig_max_freqs: HashMap<PathBuf, u64>,
    orig_governors: HashMap<PathBuf, String>,
    orig_epps: HashMap<PathBuf, String>,
    orig_amd_power_caps: HashMap<PathBuf, u64>,
    orig_intel_no_turbo: Option<String>,
    orig_amd_boost: Option<String>,
    last_nvidia_gpus: Vec<NvidiaGpuReading>,
    last_alert_at: Option<Instant>,
}

impl ThrottleEnforcer {
    pub fn new(dry_run: bool) -> Self {
        Self::with_roots(
            dry_run,
            PathBuf::from("/sys"),
            PathBuf::from("/proc"),
            PathBuf::from("/sys/fs/cgroup"),
            PathBuf::from(DEFAULT_FROZEN_STATE_PATH),
        )
    }

    pub fn with_roots(
        dry_run: bool,
        sysfs_root: PathBuf,
        proc_root: PathBuf,
        cgroup_root: PathBuf,
        frozen_state_path: PathBuf,
    ) -> Self {
        Self {
            dry_run,
            sysfs_root,
            proc_root,
            cgroup_root,
            frozen_state_path,
            signal_fn: signal_pid_verified_linux,
            last_applied: None,
            cpu_controls_dirty: false,
            gpu_power_dirty: false,
            frozen_pids: HashMap::new(),
            orig_max_freqs: HashMap::new(),
            orig_governors: HashMap::new(),
            orig_epps: HashMap::new(),
            orig_amd_power_caps: HashMap::new(),
            orig_intel_no_turbo: None,
            orig_amd_boost: None,
            last_nvidia_gpus: Vec::new(),
            last_alert_at: None,
        }
    }

    #[cfg(test)]
    pub fn with_signal_fn(mut self, f: SignalFn) -> Self {
        self.signal_fn = f;
        self
    }

    pub fn frozen_count(&self) -> usize {
        self.frozen_pids.len()
    }

    fn persist_frozen_pids(&self) {
        if self.dry_run {
            return;
        }
        let json = serialize_frozen_pids(&self.frozen_pids);
        if let Err(e) = write_file_atomic(&self.frozen_state_path, &json) {
            if !STATE_WRITE_WARNED.swap(true, Ordering::Relaxed) {
                eprintln!(
                    "[ce-thermald] WARN: failed writing {}: {}",
                    self.frozen_state_path.display(),
                    e
                );
            }
        }
    }

    /// Loads any orphaned frozen PIDs left behind in `/run/ce-os/thermal-frozen.json` by a
    /// prior crash, OOM-kill, or OTA restart and immediately thaws them (verified by starttime).
    pub fn recover_orphaned_frozen_on_startup(&mut self) -> usize {
        if self.dry_run {
            return 0;
        }
        let Ok(raw) = fs::read_to_string(&self.frozen_state_path) else {
            return 0;
        };
        let entries = parse_frozen_pids(&raw);
        if entries.is_empty() {
            return 0;
        }
        for (pid, st) in entries {
            self.frozen_pids.insert(pid, st);
        }
        let thawed = self.thaw_all_frozen();
        if thawed > 0 {
            eprintln!(
                "[ce-thermald] startup recovery thawed {} orphaned frozen compute PID(s) from {}",
                thawed,
                self.frozen_state_path.display()
            );
        }
        thawed
    }

    pub fn apply_policy(
        &mut self,
        policy: EffectivePolicy,
        max_temp_c: Option<f64>,
        nvidia_gpus: &[NvidiaGpuReading],
    ) -> Vec<String> {
        let mut actions = Vec::new();
        let changed = self.last_applied != Some(policy);
        if !nvidia_gpus.is_empty() {
            self.last_nvidia_gpus = nvidia_gpus.to_vec();
        }

        if changed {
            if self
                .last_applied
                .map_or(true, |p| p.thermal_level != policy.thermal_level)
            {
                actions.push(format!("level->{}", policy.thermal_level.as_str()));
            }
            if self
                .last_applied
                .map_or(false, |p| p.battery_conserve_active != policy.battery_conserve_active)
                || (self.last_applied.is_none() && policy.battery_conserve_active)
            {
                actions.push(if policy.battery_conserve_active {
                    "battery_conserve->on".to_string()
                } else {
                    "battery_conserve->off".to_string()
                });
            }
            if self
                .last_applied
                .map_or(false, |p| p.power_budget_exceeded != policy.power_budget_exceeded)
                || (self.last_applied.is_none() && policy.power_budget_exceeded)
            {
                actions.push(if policy.power_budget_exceeded {
                    "power_budget->throttled".to_string()
                } else {
                    "power_budget->normal".to_string()
                });
            }

            if !self.dry_run {
                // Skip futile cpufreq/fan writes on VirtualizedNoSensors unless BatteryConserve/budget throttled.
                if policy.thermal_level != ThermalLevel::VirtualizedNoSensors
                    || policy.force_powersave
                    || self.cpu_controls_dirty
                {
                    self.apply_cpu_controls(policy, &mut actions);
                }
                self.apply_cgroup_quotas(policy, &mut actions);
                self.apply_gpu_power_controls(policy, nvidia_gpus, &mut actions);
                self.apply_fan_control(policy.thermal_level, &mut actions);
            }
            self.last_applied = Some(policy);
        }

        if !self.dry_run {
            if policy.freeze_batch_workers {
                let pruned = self.prune_dead_frozen();
                let newly_frozen = self.freeze_allowlisted_workers();
                if pruned > 0 || newly_frozen > 0 {
                    self.persist_frozen_pids();
                }
                if newly_frozen > 0 {
                    actions.push(format!("froze_{}_compute_pids", newly_frozen));
                }
            } else if !self.frozen_pids.is_empty() {
                let thawed = self.thaw_all_frozen();
                if thawed > 0 {
                    actions.push(format!("thawed_{}_compute_pids", thawed));
                }
            }
        }

        // Rate-limited alert log (max once every 5 minutes) when Hot or Critical
        if matches!(
            policy.thermal_level,
            ThermalLevel::Hot | ThermalLevel::Critical
        ) {
            let should_alert = self
                .last_alert_at
                .map_or(true, |t| t.elapsed() >= Duration::from_secs(300));
            if should_alert {
                self.last_alert_at = Some(Instant::now());
                let t_str = max_temp_c
                    .map(|v| format!("{:.1}C", v))
                    .unwrap_or_else(|| "unknown".to_string());
                eprintln!(
                    "[ce-thermald] THERMAL ALERT level={} max_temp={} quota={}% frozen_pids={} battery_conserve={}",
                    policy.thermal_level.as_str(),
                    t_str,
                    policy.compute_cpu_quota_pct,
                    self.frozen_pids.len(),
                    policy.battery_conserve_active,
                );
                actions.push(format!("alert:{}", t_str));
            }
        }

        actions
    }

    fn write_sysfs(path: &Path, val: &str) -> bool {
        if !path.exists() {
            return false;
        }
        let file = OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(path)
            .or_else(|_| OpenOptions::new().write(true).open(path));
        file.and_then(|mut f| f.write_all(val.as_bytes())).is_ok()
    }

    fn apply_gpu_power_controls(
        &mut self,
        policy: EffectivePolicy,
        nvidia_gpus: &[NvidiaGpuReading],
        actions: &mut Vec<String>,
    ) {
        let should_cap = policy.force_powersave && policy.freq_cap_pct < 100;
        if !should_cap && !self.gpu_power_dirty {
            return;
        }
        let cap_pct = if should_cap { policy.freq_cap_pct } else { 100 };
        let nv_actions = apply_nvidia_power_limits(nvidia_gpus, cap_pct, !should_cap, self.dry_run);
        let amd_actions = apply_amd_gpu_power_caps(
            &self.sysfs_root,
            cap_pct,
            !should_cap,
            self.dry_run,
            &mut self.orig_amd_power_caps,
        );
        if !nv_actions.is_empty() || !amd_actions.is_empty() {
            actions.extend(nv_actions);
            actions.extend(amd_actions);
        }
        self.gpu_power_dirty = should_cap;
    }

    fn apply_cpu_controls(&mut self, policy: EffectivePolicy, actions: &mut Vec<String>) {
        if !policy.force_powersave && !self.cpu_controls_dirty {
            return;
        }

        let no_turbo_path = self.sysfs_root.join("devices/system/cpu/intel_pstate/no_turbo");
        let amd_boost_path = self.sysfs_root.join("devices/system/cpu/cpufreq/boost");

        if policy.disable_turbo {
            if self.orig_intel_no_turbo.is_none() {
                self.orig_intel_no_turbo =
                    fs::read_to_string(&no_turbo_path).ok().map(|s| s.trim().to_string());
            }
            if Self::write_sysfs(&no_turbo_path, "1") {
                actions.push("intel_no_turbo=1".to_string());
            }

            if self.orig_amd_boost.is_none() {
                self.orig_amd_boost =
                    fs::read_to_string(&amd_boost_path).ok().map(|s| s.trim().to_string());
            }
            if Self::write_sysfs(&amd_boost_path, "0") {
                actions.push("amd_boost=0".to_string());
            }
        } else {
            let restore_nt = self.orig_intel_no_turbo.as_deref().unwrap_or("0");
            if Self::write_sysfs(&no_turbo_path, restore_nt) {
                actions.push(format!("intel_no_turbo={}", restore_nt));
            }
            let restore_ab = self.orig_amd_boost.as_deref().unwrap_or("1");
            if Self::write_sysfs(&amd_boost_path, restore_ab) {
                actions.push(format!("amd_boost={}", restore_ab));
            }
        }

        let target_epp = if matches!(
            policy.thermal_level,
            ThermalLevel::Hot | ThermalLevel::Critical
        ) || policy.battery_conserve_active
            || policy.power_budget_severe
        {
            Some("power")
        } else if policy.force_powersave {
            Some("balance_power")
        } else {
            None
        };
        let cap_pct = policy.freq_cap_pct as u64;

        let mut capped_cpus = 0usize;
        let mut powersave_cpus = 0usize;
        if let Ok(entries) = fs::read_dir(self.sysfs_root.join("devices/system/cpu")) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if !name.starts_with("cpu")
                    || name.len() <= 3
                    || !name[3..].chars().all(|c| c.is_ascii_digit())
                {
                    continue;
                }
                let cpufreq = entry.path().join("cpufreq");
                if !cpufreq.is_dir() {
                    continue;
                }

                let gov_p = cpufreq.join("scaling_governor");
                if policy.force_powersave {
                    if !self.orig_governors.contains_key(&gov_p) {
                        if let Ok(orig) = fs::read_to_string(&gov_p) {
                            let t = orig.trim();
                            if !t.is_empty() {
                                self.orig_governors.insert(gov_p.clone(), t.to_string());
                            }
                        }
                    }
                    if Self::write_sysfs(&gov_p, "powersave") {
                        powersave_cpus += 1;
                    }
                } else {
                    let restore_gov = self
                        .orig_governors
                        .get(&gov_p)
                        .cloned()
                        .unwrap_or_else(|| pick_default_normal_governor(&cpufreq));
                    let _ = Self::write_sysfs(&gov_p, &restore_gov);
                }

                let epp_p = cpufreq.join("energy_performance_preference");
                if let Some(epp) = target_epp {
                    if !self.orig_epps.contains_key(&epp_p) {
                        if let Ok(orig) = fs::read_to_string(&epp_p) {
                            let t = orig.trim();
                            if !t.is_empty() {
                                self.orig_epps.insert(epp_p.clone(), t.to_string());
                            }
                        }
                    }
                    let _ = Self::write_sysfs(&epp_p, epp);
                } else if let Some(orig) = self.orig_epps.get(&epp_p) {
                    let _ = Self::write_sysfs(&epp_p, orig);
                } else {
                    let _ = Self::write_sysfs(&epp_p, "balance_performance");
                }

                let max_p = cpufreq.join("scaling_max_freq");
                let info_max_p = cpufreq.join("cpuinfo_max_freq");
                let info_min_p = cpufreq.join("cpuinfo_min_freq");
                let base_max = if let Some(&cached) = self.orig_max_freqs.get(&max_p) {
                    Some(cached)
                } else {
                    let v = fs::read_to_string(&max_p)
                        .or_else(|_| fs::read_to_string(&info_max_p))
                        .ok()
                        .and_then(|s| s.trim().parse::<u64>().ok());
                    if let Some(m) = v {
                        self.orig_max_freqs.insert(max_p.clone(), m);
                    }
                    v
                };
                if let Some(max_khz) = base_max {
                    let min_khz = fs::read_to_string(&info_min_p)
                        .ok()
                        .and_then(|s| s.trim().parse::<u64>().ok())
                        .unwrap_or(400_000);
                    let target = ((max_khz * cap_pct) / 100).max(min_khz).min(max_khz);
                    if Self::write_sysfs(&max_p, &target.to_string()) {
                        capped_cpus += 1;
                    }
                }
            }
        }
        if powersave_cpus > 0 {
            actions.push(format!("cpu_governor=powersave({})", powersave_cpus));
        }
        if capped_cpus > 0 {
            actions.push(format!("cpu_freq_cap={}%({})", cap_pct, capped_cpus));
        }

        self.cpu_controls_dirty = policy.force_powersave;
    }

    fn apply_cgroup_quotas(&self, policy: EffectivePolicy, actions: &mut Vec<String>) {
        let pct = policy.compute_cpu_quota_pct;
        let period_us: u64 = 100_000;
        let cores = std::thread::available_parallelism()
            .map(|n| n.get() as u64)
            .unwrap_or(1)
            .max(1);
        let quota_str = if pct >= 100 {
            "max 100000".to_string()
        } else {
            let quota_us = ((cores * period_us * pct as u64) / 100).max(10_000);
            format!("{} {}", quota_us, period_us)
        };
        let slices = [
            self.cgroup_root.join("ce-compute.slice/cpu.max"),
            self.cgroup_root.join("ce-agent.slice/cpu.max"),
            self.cgroup_root.join("ce-build.slice/cpu.max"),
        ];
        let mut applied = 0usize;
        for s in &slices {
            if Self::write_sysfs(s, &quota_str) {
                applied += 1;
            }
        }
        if applied > 0 {
            actions.push(format!("cgroup_cpu_max={}({})", pct, applied));
        }
    }

    fn apply_fan_control(&self, level: ThermalLevel, actions: &mut Vec<String>) {
        if self.sysfs_root != Path::new("/sys") {
            return;
        }
        if level == ThermalLevel::VirtualizedNoSensors {
            return;
        }
        let ibm_fan = Path::new("/proc/acpi/ibm/fan");
        if !ibm_fan.exists() {
            return;
        }
        let cmd = match level {
            ThermalLevel::Critical => "level full-speed\n",
            ThermalLevel::Hot => "level 7\n",
            ThermalLevel::Warm
            | ThermalLevel::SensorBlind
            | ThermalLevel::Normal
            | ThermalLevel::VirtualizedNoSensors => "level auto\n",
        };
        if Self::write_sysfs(ibm_fan, cmd) {
            actions.push(format!("thinkpad_fan={}", cmd.trim()));
        }
    }

    fn prune_dead_frozen(&mut self) -> usize {
        let before = self.frozen_pids.len();
        let proc_root = &self.proc_root;
        self.frozen_pids.retain(|&pid, expected_start| {
            let expected = *expected_start;
            let stat_p = proc_root.join(pid.to_string()).join("stat");
            fs::read_to_string(stat_p)
                .ok()
                .and_then(|s| parse_proc_stat(&s))
                .map_or(false, |(_, actual_start)| actual_start == expected)
        });
        before.saturating_sub(self.frozen_pids.len())
    }

    fn freeze_allowlisted_workers(&mut self) -> usize {
        let self_pid = std::process::id() as i32;
        let mut newly_frozen = 0usize;
        let Ok(entries) = fs::read_dir(&self.proc_root) else {
            return 0;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Ok(pid) = name.to_string_lossy().parse::<i32>() else {
                continue;
            };
            if pid <= 1 || pid == self_pid || self.frozen_pids.contains_key(&pid) {
                continue;
            }
            let pdir = entry.path();
            let Ok(stat) = fs::read_to_string(pdir.join("stat")) else {
                continue;
            };
            let Some((comm, start_time)) = parse_proc_stat(&stat) else {
                continue;
            };
            if !is_throttlable_worker(&comm) {
                continue;
            }
            // Strict cgroup slice scoping: NEVER freeze interactive user shells/builds or system.slice!
            let Ok(cgroup_text) = fs::read_to_string(pdir.join("cgroup")) else {
                continue;
            };
            if !is_in_governed_cgroup(&cgroup_text) {
                continue;
            }
            if (self.signal_fn)(&self.proc_root, pid, SIGSTOP, start_time, true).is_ok() {
                self.frozen_pids.insert(pid, start_time);
                newly_frozen += 1;
            }
        }
        newly_frozen
    }

    /// Thaws all recorded frozen PIDs with pidfd + starttime verification.
    /// Retains any PID whose `SIGCONT` failed with a transient error (non-`ESRCH`) so the next
    /// tick retries cleanly instead of abandoning the PID in `T` state!
    pub fn thaw_all_frozen(&mut self) -> usize {
        let mut thawed = 0usize;
        let prev: Vec<(i32, u64)> = self.frozen_pids.drain().collect();
        let mut retained: HashMap<i32, u64> = HashMap::new();

        for (pid, expected_start) in prev {
            if !verify_pid_identity(&self.proc_root, pid, expected_start, false) {
                // Process already exited or PID was reused -> safe to drop from map.
                continue;
            }
            match (self.signal_fn)(&self.proc_root, pid, SIGCONT, expected_start, false) {
                Ok(()) => thawed += 1,
                Err(ESRCH_ERRNO) => {
                    // Exited concurrently -> safe to drop.
                }
                Err(_) => {
                    // Transient failure (e.g. EPERM) -> keep tracked so next tick retries!
                    retained.insert(pid, expected_start);
                }
            }
        }

        self.frozen_pids = retained;
        self.persist_frozen_pids();
        thawed
    }

    pub fn restore_on_exit(&mut self) {
        if self.dry_run {
            return;
        }
        let _ = self.thaw_all_frozen();
        let normal = compute_effective_policy(ThermalLevel::Normal, false, false, false);
        let mut dummy = Vec::new();
        self.apply_cpu_controls(normal, &mut dummy);
        self.apply_cgroup_quotas(normal, &mut dummy);
        let nv = self.last_nvidia_gpus.clone();
        self.apply_gpu_power_controls(normal, &nv, &mut dummy);
        self.apply_fan_control(ThermalLevel::Normal, &mut dummy);
    }
}

fn pick_default_normal_governor(cpufreq_dir: &Path) -> String {
    if let Ok(avail) = fs::read_to_string(cpufreq_dir.join("scaling_available_governors")) {
        let govs: Vec<&str> = avail.split_whitespace().collect();
        for preferred in ["schedutil", "ondemand", "powersave", "performance"] {
            if govs.contains(&preferred) {
                return preferred.to_string();
            }
        }
    }
    "schedutil".to_string()
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn opt_u8_json(v: Option<u8>) -> String {
    v.map(|n| n.to_string())
        .unwrap_or_else(|| "null".to_string())
}

pub fn snapshot_to_json(snap: &ThermalSnapshot) -> String {
    let max_t = snap
        .max_temp_c
        .map(|v| format!("{:.1}", v))
        .unwrap_or_else(|| "null".to_string());
    let fan = snap
        .fan_rpm
        .map(|v| v.to_string())
        .unwrap_or_else(|| "null".to_string());
    let virt_kind_json = snap
        .virt_kind
        .as_deref()
        .map(|s| format!("\"{}\"", json_escape(s)))
        .unwrap_or_else(|| "null".to_string());
    let bat_pct = opt_u8_json(snap.battery_pct);
    let watts_now = snap
        .watts_now
        .map(|v| format!("{:.2}", v))
        .unwrap_or_else(|| "null".to_string());
    let power_budget = snap
        .power_budget_watts
        .map(|v| format!("{:.2}", v))
        .unwrap_or_else(|| "null".to_string());
    let cb_bats: Vec<String> = snap
        .charge_band
        .batteries
        .iter()
        .map(|b| format!("\"{}\"", json_escape(b)))
        .collect();
    let charge_band_json = format!(
        "{{\"target_start_pct\":{},\"target_end_pct\":{},\"actual_start_pct\":{},\"actual_end_pct\":{},\"supported\":{},\"enforced\":{},\"batteries\":[{}]}}",
        snap.charge_band.target_start_pct,
        snap.charge_band.target_end_pct,
        opt_u8_json(snap.charge_band.actual_start_pct),
        opt_u8_json(snap.charge_band.actual_end_pct),
        snap.charge_band.supported,
        snap.charge_band.enforced,
        cb_bats.join(","),
    );
    let sensors_json: Vec<String> = snap
        .sensors
        .iter()
        .take(32)
        .map(|s| {
            format!(
                "{{\"name\":\"{}\",\"temp_c\":{:.1}}}",
                json_escape(&s.name),
                s.temp_c
            )
        })
        .collect();
    let actions_json: Vec<String> = snap
        .actions_taken
        .iter()
        .map(|a| format!("\"{}\"", json_escape(a)))
        .collect();

    format!(
        "{{\"ok\":true,\"cell\":\"ce.thermal\",\"ce_uri\":\"ce://thermal/governor\",\"version\":\"{}\",\"level\":\"{}\",\"max_temp_c\":{},\"effective_ceiling_c\":{},\"virtualized\":{},\"virt_kind\":{},\"host_managed_thermal\":{},\"on_battery\":{},\"ac_online\":{},\"battery_discharging\":{},\"battery_pct\":{},\"battery_conserve_active\":{},\"ac_stable_secs\":{},\"ac_stable_hysteresis_secs\":{},\"watts_now\":{},\"power_budget_watts\":{},\"power_budget_exceeded\":{},\"charge_band\":{},\"fan_rpm\":{},\"admit_compute\":{},\"compute_cpu_quota_pct\":{},\"freq_cap_pct\":{},\"turbo_disabled\":{},\"frozen_pids\":{},\"sensor_count\":{},\"sensors\":[{}],\"actions\":[{}],\"updated_unix\":{},\"uptime_s\":{}}}",
        snap.version,
        snap.level.as_str(),
        max_t,
        snap.effective_ceiling_c,
        snap.virtualized,
        virt_kind_json,
        snap.host_managed_thermal,
        snap.on_battery,
        snap.ac_online,
        snap.battery_discharging,
        bat_pct,
        snap.battery_conserve_active,
        snap.ac_stable_secs,
        snap.ac_stable_hysteresis_secs,
        watts_now,
        power_budget,
        snap.power_budget_exceeded,
        charge_band_json,
        fan,
        snap.admit_compute,
        snap.compute_cpu_quota_pct,
        snap.freq_cap_pct,
        snap.turbo_disabled,
        snap.frozen_pids,
        snap.sensors.len(),
        sensors_json.join(","),
        actions_json.join(","),
        snap.updated_unix,
        snap.uptime_s,
    )
}

pub fn write_file_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = PathBuf::from(format!("{}.{}.tmp", path.display(), std::process::id()));
    {
        let mut f = File::create(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.write_all(b"\n")?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn handle_http_client(mut stream: TcpStream, shared_json: &Arc<Mutex<String>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut buf = [0u8; 1024];
    let n = match stream.read(&mut buf) {
        Ok(n) if n > 0 => n,
        _ => return,
    };
    let req = String::from_utf8_lossy(&buf[..n]);
    let first_line = req.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/");

    // Strictly read-only GET endpoints on loopback 127.0.0.1!
    let (status, body) = if method != "GET" {
        (
            "405 Method Not Allowed",
            "{\"ok\":false,\"error\":\"read-only thermal daemon\"}".to_string(),
        )
    } else if path == "/health" || path == "/api/thermal" || path == "/" {
        let j = shared_json
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "{\"ok\":false}".to_string());
        ("200 OK", j)
    } else {
        (
            "404 Not Found",
            "{\"ok\":false,\"error\":\"not found\"}".to_string(),
        )
    };

    let resp = format!(
        "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n{}",
        status,
        body.len(),
        body
    );
    let _ = stream.write_all(resp.as_bytes());
}

/// Spawns blocking loopback HTTP status server (0 idle wakeups/sec; per-client short-lived
/// thread prevents a stalled local client from blocking `/api/thermal`).
fn spawn_http_telemetry(shared_json: Arc<Mutex<String>>, port_file: PathBuf) -> Option<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").ok()?;
    let port = listener.local_addr().ok()?.port();
    let _ = write_file_atomic(&port_file, &port.to_string());

    thread::spawn(move || {
        for incoming in listener.incoming() {
            if SHUTDOWN_FLAG.load(Ordering::Relaxed) {
                break;
            }
            if let Ok(stream) = incoming {
                let s = Arc::clone(&shared_json);
                let _ = thread::Builder::new()
                    .name("thermal-http".to_string())
                    .spawn(move || handle_http_client(stream, &s));
            }
        }
    });
    Some(port)
}

fn install_panic_thaw_hook(proc_root: PathBuf, frozen_state_path: PathBuf, dry_run: bool) {
    if dry_run {
        return;
    }
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Ok(raw) = fs::read_to_string(&frozen_state_path) {
            for (pid, st) in parse_frozen_pids(&raw) {
                let _ = signal_pid_verified_linux(&proc_root, pid, SIGCONT, st, false);
            }
            let _ = write_file_atomic(&frozen_state_path, "{\"version\":1,\"pids\":[]}");
        }
        prev(info);
    }));
}

fn warn_if_non_root(dry_run: bool) {
    #[cfg(target_os = "linux")]
    if !dry_run {
        let uid = unsafe { geteuid() };
        if uid != 0 && !NON_ROOT_WARNED.swap(true, Ordering::Relaxed) {
            eprintln!(
                "[ce-thermald] WARN: running as non-root uid={}; sysfs/cgroup/SIGSTOP controls may fail with EACCES",
                uid
            );
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = dry_run;
}

fn run_daemon(cfg: ThermalConfig, once: bool, is_probe: bool) -> i32 {
    install_signal_handlers();
    warn_if_non_root(cfg.dry_run);
    if !once {
        install_panic_thaw_hook(
            cfg.proc_root.clone(),
            cfg.frozen_state_path.clone(),
            cfg.dry_run,
        );
    }

    let started = Instant::now();
    let virt_kind = detect_virtualization(&cfg.sysfs_root, &cfg.proc_root);
    let virtualized = virt_kind.is_some();

    let mut enforcer = ThrottleEnforcer::with_roots(
        cfg.dry_run,
        cfg.sysfs_root.clone(),
        cfg.proc_root.clone(),
        cfg.cgroup_root.clone(),
        cfg.frozen_state_path.clone(),
    );
    // Auto-thaw any PIDs orphaned in T-state by a prior daemon crash / OOM / OTA restart!
    if !once {
        let _ = enforcer.recover_orphaned_frozen_on_startup();
    }

    let mut level = ThermalLevel::Normal;
    let mut sensor_missing_since: Option<Instant> = None;
    let mut battery_gov = BatteryConserveGovernor::new(cfg.ac_stable_hysteresis_secs);
    let mut budget_gov = PowerBudgetGovernor::new(cfg.power_budget_watts);
    let mut rapl = RaplTracker::new();
    let mut last_charge_band_check: Option<Instant> = None;
    let mut last_nvidia_poll: Option<Instant> = None;
    let mut cached_nvidia: Vec<NvidiaGpuReading> = Vec::new();
    let mut prev_ac_online: Option<bool> = None;

    let shared_json = Arc::new(Mutex::new("{\"ok\":true,\"level\":\"starting\"}".to_string()));
    let bound_port = if !once && !cfg.dry_run {
        spawn_http_telemetry(Arc::clone(&shared_json), cfg.port_file.clone())
    } else {
        None
    };

    if let Some(p) = bound_port {
        eprintln!(
            "[ce-thermald] started ce://thermal/governor on 127.0.0.1:{} (ceiling_ac={}C, ac_stable={}s, charge_band={}-{}%, budget_w={:?}, virt={:?}, dry_run={})",
            p,
            cfg.ceiling_ac_c,
            cfg.ac_stable_hysteresis_secs,
            cfg.charge_band.start_pct,
            cfg.charge_band.end_pct,
            cfg.power_budget_watts,
            virt_kind,
            cfg.dry_run
        );
    }

    let mut last_write: Option<Instant> = None;

    loop {
        let elapsed = started.elapsed();
        let elapsed_s = elapsed.as_secs_f64();
        let elapsed_mono_ms = elapsed.as_millis().min(u64::MAX as u128) as u64;

        // Rate-limited optional NVIDIA GPU probe (only when real /sys + /dev/nvidiactl exist)
        if cfg.sysfs_root == Path::new("/sys")
            && last_nvidia_poll
                .map_or(true, |t| t.elapsed() >= Duration::from_secs(NVIDIA_POLL_INTERVAL_SECS))
        {
            cached_nvidia = probe_nvidia_gpus();
            last_nvidia_poll = Some(Instant::now());
        }

        let probe = probe_hardware(
            &cfg.sysfs_root,
            cfg.charge_band,
            &mut rapl,
            elapsed_s,
            cached_nvidia.clone(),
        );

        let missing_secs = if probe.max_temp_c.is_none() {
            let since = sensor_missing_since.get_or_insert_with(Instant::now);
            since.elapsed().as_secs()
        } else {
            sensor_missing_since = None;
            0
        };

        let (next_level, eff_ceiling) = compute_next_level_with_virt(
            level,
            probe.max_temp_c,
            cfg.ceiling_ac_c,
            probe.on_battery,
            missing_secs,
            virtualized,
            cfg.vm_policy,
            is_probe,
        );
        let level_changed = next_level != level;
        level = next_level;

        let bat_transition = battery_gov.update_ms(
            probe.ac_online,
            probe.battery_discharging,
            elapsed_mono_ms,
        );
        budget_gov.update(probe.watts_now);

        let policy = compute_effective_policy(
            level,
            battery_gov.active,
            budget_gov.exceeded,
            budget_gov.severe,
        );
        let mut actions = enforcer.apply_policy(policy, probe.max_temp_c, &probe.nvidia_gpus);

        if matches!(
            bat_transition,
            BatteryTransition::Entered | BatteryTransition::Exited
        ) {
            eprintln!(
                "[ce-thermald] battery_conserve={} ac_online={} battery_pct={:?} admit_compute={} frozen_pids={}",
                battery_gov.active,
                probe.ac_online,
                probe.battery_pct,
                policy.admit_compute,
                enforcer.frozen_count()
            );
        }

        let ac_changed = prev_ac_online.map_or(true, |prev| prev != probe.ac_online);
        prev_ac_online = Some(probe.ac_online);
        let need_cb_check = ac_changed
            || last_charge_band_check
                .map_or(true, |t| t.elapsed() >= Duration::from_secs(CHARGE_BAND_REENFORCE_SECS));
        let charge_band_status = if need_cb_check {
            last_charge_band_check = Some(Instant::now());
            let (cb_stat, cb_actions) =
                enforce_charge_band(&cfg.sysfs_root, cfg.charge_band, cfg.dry_run);
            actions.extend(cb_actions);
            cb_stat
        } else {
            probe.charge_band
        };

        let snap = ThermalSnapshot {
            version: env!("CARGO_PKG_VERSION"),
            level,
            max_temp_c: probe.max_temp_c,
            effective_ceiling_c: eff_ceiling,
            virtualized,
            virt_kind: virt_kind.clone(),
            host_managed_thermal: level == ThermalLevel::VirtualizedNoSensors,
            on_battery: probe.on_battery,
            ac_online: probe.ac_online,
            battery_discharging: probe.battery_discharging,
            battery_pct: probe.battery_pct,
            battery_conserve_active: battery_gov.active,
            ac_stable_secs: battery_gov.ac_stable_secs,
            ac_stable_hysteresis_secs: battery_gov.hysteresis_secs,
            watts_now: probe.watts_now,
            power_budget_watts: budget_gov.budget_watts,
            power_budget_exceeded: budget_gov.exceeded,
            charge_band: charge_band_status,
            fan_rpm: probe.fan_rpm,
            admit_compute: policy.admit_compute,
            compute_cpu_quota_pct: policy.compute_cpu_quota_pct,
            freq_cap_pct: policy.freq_cap_pct,
            turbo_disabled: policy.disable_turbo,
            frozen_pids: enforcer.frozen_count(),
            sensors: probe.sensors,
            actions_taken: actions,
            updated_unix: now_unix(),
            uptime_s: started.elapsed().as_secs(),
        };

        let json = snapshot_to_json(&snap);
        if let Ok(mut guard) = shared_json.lock() {
            *guard = json.clone();
        }

        let allow_state_write = !cfg.dry_run || cfg.state_path_explicit;
        let state_changed = level_changed
            || matches!(
                bat_transition,
                BatteryTransition::Entered | BatteryTransition::Exited
            );
        if allow_state_write
            && (once
                || state_changed
                || last_write.map_or(true, |t| t.elapsed() >= Duration::from_secs(5)))
        {
            if let Err(e) = write_file_atomic(&cfg.state_path, &json) {
                if !STATE_WRITE_WARNED.swap(true, Ordering::Relaxed) {
                    eprintln!(
                        "[ce-thermald] WARN: failed writing {}: {}",
                        cfg.state_path.display(),
                        e
                    );
                }
            }
            if !cfg.dry_run {
                let _ = write_file_atomic(&cfg.backup_state_path, &json);
            }
            last_write = Some(Instant::now());
        }

        if once {
            println!("{}", json);
            break;
        }

        if SHUTDOWN_FLAG.load(Ordering::Relaxed) {
            break;
        }

        // <= 1 wakeup/sec (1s active, 2s normal/virtualized) to preserve deep laptop C-states.
        let sleep_s = policy.poll_interval_secs().max(1);
        for _ in 0..sleep_s {
            if SHUTDOWN_FLAG.load(Ordering::Relaxed) {
                break;
            }
            thread::sleep(Duration::from_secs(1));
        }
        if SHUTDOWN_FLAG.load(Ordering::Relaxed) {
            break;
        }
    }

    enforcer.restore_on_exit();
    0
}

fn parse_cli_args(args: &[String]) -> (String, ThermalConfig, bool) {
    let cmd = args.get(1).map(String::as_str).unwrap_or("probe").to_string();
    let mut cfg = ThermalConfig::default();
    let mut once = false;
    let mut raw_charge_start: Option<u8> = None;
    let mut raw_charge_end: Option<u8> = None;

    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--ceiling" => {
                if let Some(v) = args.get(i + 1).and_then(|s| s.parse::<i32>().ok()) {
                    cfg.ceiling_ac_c = v.clamp(MIN_CEILING_C, MAX_CEILING_C);
                    i += 1;
                }
            }
            "--ac-stable-secs" => {
                if let Some(v) = args.get(i + 1).and_then(|s| s.parse::<u64>().ok()) {
                    cfg.ac_stable_hysteresis_secs =
                        v.clamp(MIN_AC_STABLE_HYSTERESIS_SECS, MAX_AC_STABLE_HYSTERESIS_SECS);
                    i += 1;
                }
            }
            "--charge-start" => {
                if let Some(v) = args.get(i + 1).and_then(|s| s.parse::<u8>().ok()) {
                    raw_charge_start = Some(v);
                    i += 1;
                }
            }
            "--charge-end" => {
                if let Some(v) = args.get(i + 1).and_then(|s| s.parse::<u8>().ok()) {
                    raw_charge_end = Some(v);
                    i += 1;
                }
            }
            "--charge-band" => {
                if let Some(cb) = args
                    .get(i + 1)
                    .and_then(|s| ChargeBandConfig::parse_band(s))
                {
                    cfg.charge_band = cb;
                    raw_charge_start = None;
                    raw_charge_end = None;
                    i += 1;
                }
            }
            "--power-budget-watts" => {
                if let Some(w) = args
                    .get(i + 1)
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|w| w.is_finite() && *w >= MIN_POWER_BUDGET_WATTS)
                {
                    cfg.power_budget_watts = Some(w);
                    i += 1;
                }
            }
            "--vm-policy" => {
                if let Some(p) = args.get(i + 1).and_then(|s| VmPolicy::parse(s)) {
                    cfg.vm_policy = p;
                    i += 1;
                }
            }
            "--sysfs-root" => {
                if let Some(v) = args.get(i + 1) {
                    cfg.sysfs_root = PathBuf::from(v);
                    i += 1;
                }
            }
            "--frozen-state-path" => {
                if let Some(v) = args.get(i + 1) {
                    cfg.frozen_state_path = PathBuf::from(v);
                    i += 1;
                }
            }
            "--state-path" => {
                if let Some(v) = args.get(i + 1) {
                    cfg.state_path = PathBuf::from(v);
                    cfg.state_path_explicit = true;
                    i += 1;
                }
            }
            "--port-file" => {
                if let Some(v) = args.get(i + 1) {
                    cfg.port_file = PathBuf::from(v);
                    i += 1;
                }
            }
            "--dry-run" => cfg.dry_run = true,
            "--once" => once = true,
            _ => {}
        }
        i += 1;
    }

    // Apply --charge-start / --charge-end together after parsing so order never causes premature clamping!
    if raw_charge_start.is_some() || raw_charge_end.is_some() {
        cfg.charge_band = ChargeBandConfig::new(
            raw_charge_start.unwrap_or(cfg.charge_band.start_pct),
            raw_charge_end.unwrap_or(cfg.charge_band.end_pct),
        );
    }

    (cmd, cfg, once)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (cmd, mut cfg, once) = parse_cli_args(&args);

    match cmd.as_str() {
        "probe" => {
            cfg.dry_run = true;
            std::process::exit(run_daemon(cfg, true, true));
        }
        "daemon" => {
            std::process::exit(run_daemon(cfg, once, false));
        }
        "--version" | "-V" | "version" => {
            println!("ce-thermald {}", env!("CARGO_PKG_VERSION"));
        }
        _ => {
            eprintln!(
                "usage: ce-thermald probe | daemon [--ceiling 75] [--ac-stable-secs 15] [--charge-band 40-80] [--power-budget-watts W] [--vm-policy auto|passthrough|fail-closed] [--sysfs-root /sys] [--dry-run] [--once] | version"
            );
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::power::{parse_nvidia_smi_csv, parse_power_toml};
    use std::sync::atomic::{AtomicUsize, Ordering as AOrd};

    static TEST_DIR_COUNTER: AtomicUsize = AtomicUsize::new(1);

    fn make_temp_dir(label: &str) -> PathBuf {
        let id = TEST_DIR_COUNTER.fetch_add(1, AOrd::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ce-thermald-r3-test-{}-{}-{}",
            label,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_mock(path: &Path, content: &str) {
        if let Some(p) = path.parent() {
            fs::create_dir_all(p).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    // --- Thermal Hysteresis & Core Tests ---

    #[test]
    fn hysteresis_escalates_immediately_and_cools_with_5c_margin() {
        let (lvl, eff) = compute_next_level(ThermalLevel::Normal, Some(60.0), 75, false, 0);
        assert_eq!((lvl, eff), (ThermalLevel::Normal, 75));
        assert!(lvl.admit_compute());

        let (lvl, _) = compute_next_level(lvl, Some(66.0), 75, false, 0);
        assert_eq!(lvl, ThermalLevel::Warm);
        assert!(lvl.disable_turbo());
        assert_eq!(lvl.compute_cpu_quota_pct(), 65);

        let (lvl, _) = compute_next_level(lvl, Some(73.0), 75, false, 0);
        assert_eq!(lvl, ThermalLevel::Hot);
        assert!(!lvl.admit_compute());
        assert!(lvl.freeze_batch_workers());

        let (lvl, _) = compute_next_level(lvl, Some(81.0), 75, false, 0);
        assert_eq!(lvl, ThermalLevel::Critical);
        assert_eq!(lvl.compute_cpu_quota_pct(), 15);
        assert_eq!(lvl.freq_cap_pct(), 45);

        let (lvl, _) = compute_next_level(lvl, Some(77.0), 75, false, 0);
        assert_eq!(lvl, ThermalLevel::Critical);

        let (lvl, _) = compute_next_level(lvl, Some(74.0), 75, false, 0);
        assert_eq!(lvl, ThermalLevel::Hot);

        let (lvl, _) = compute_next_level(lvl, Some(66.0), 75, false, 0);
        assert_eq!(lvl, ThermalLevel::Warm);

        let (lvl, _) = compute_next_level(lvl, Some(59.0), 75, false, 0);
        assert_eq!(lvl, ThermalLevel::Normal);
    }

    #[test]
    fn battery_mode_tightens_ceiling_by_4c() {
        let (lvl, eff) = compute_next_level(ThermalLevel::Normal, Some(69.0), 75, true, 0);
        assert_eq!(eff, 71);
        assert_eq!(lvl, ThermalLevel::Hot);
        assert!(!lvl.admit_compute());
    }

    #[test]
    fn sensor_loss_fails_closed_after_10s() {
        let (lvl, _) = compute_next_level(ThermalLevel::Normal, None, 75, false, 3);
        assert_eq!(lvl, ThermalLevel::Normal);

        let (lvl, _) = compute_next_level(ThermalLevel::Normal, None, 75, false, 10);
        assert_eq!(lvl, ThermalLevel::SensorBlind);
        assert!(!lvl.admit_compute());
        assert!(lvl.disable_turbo());
        assert_eq!(lvl.compute_cpu_quota_pct(), 60);
    }

    // --- P0 THERM-P0-03: Virtualization Detection vs Bare-Metal Fail-Closed ---

    #[test]
    fn cloud_vm_with_zero_sensors_admits_compute_while_bare_metal_fails_closed() {
        // 1. Mock Hetzner KVM cloud VM sysfs -> detected as virtualized -> VirtualizedNoSensors
        let vm_root = make_temp_dir("virt-kvm");
        let vm_sys = vm_root.join("sys");
        let vm_proc = vm_root.join("proc");
        write_mock(&vm_sys.join("class/dmi/id/sys_vendor"), "Hetzner\n");
        write_mock(&vm_sys.join("class/dmi/id/product_name"), "vServer\n");
        let vkind = detect_virtualization(&vm_sys, &vm_proc);
        assert_eq!(vkind.as_deref(), Some("kvm"));

        // Daemon mode & probe mode on VM with 0 sensors -> admit_compute=true!
        let (lvl_vm_daemon, _) = compute_next_level_with_virt(
            ThermalLevel::Normal,
            None,
            75,
            false,
            999,
            true,
            VmPolicy::Auto,
            false,
        );
        assert_eq!(lvl_vm_daemon, ThermalLevel::VirtualizedNoSensors);
        assert!(lvl_vm_daemon.admit_compute());
        assert!(!lvl_vm_daemon.disable_turbo());

        let (lvl_vm_probe, _) = compute_next_level_with_virt(
            ThermalLevel::Normal,
            None,
            75,
            false,
            0,
            true,
            VmPolicy::Auto,
            true,
        );
        assert_eq!(lvl_vm_probe, ThermalLevel::VirtualizedNoSensors);
        assert!(lvl_vm_probe.admit_compute());

        // Cloud GPU VM WITH real GPU sensor (82C) -> still governed thermally!
        let (lvl_vm_gpu_hot, _) = compute_next_level_with_virt(
            ThermalLevel::VirtualizedNoSensors,
            Some(82.0),
            75,
            false,
            0,
            true,
            VmPolicy::Auto,
            false,
        );
        assert_eq!(lvl_vm_gpu_hot, ThermalLevel::Critical);
        assert!(!lvl_vm_gpu_hot.admit_compute());

        // 2. Bare-metal host with 0 sensors -> probe MUST honestly report SensorBlind immediately!
        let bm_root = make_temp_dir("virt-baremetal");
        let bm_sys = bm_root.join("sys");
        let bm_proc = bm_root.join("proc");
        write_mock(&bm_sys.join("class/dmi/id/sys_vendor"), "LENOVO\n");
        write_mock(&bm_sys.join("class/dmi/id/product_name"), "ThinkPad T480\n");
        write_mock(&bm_proc.join("cpuinfo"), "processor : 0\nflags : fpu vme sse\n");
        assert_eq!(detect_virtualization(&bm_sys, &bm_proc), None);

        let (lvl_bm_probe, _) = compute_next_level_with_virt(
            ThermalLevel::Normal,
            None,
            75,
            false,
            0,
            false,
            VmPolicy::Auto,
            true,
        );
        assert_eq!(lvl_bm_probe, ThermalLevel::SensorBlind);
        assert!(!lvl_bm_probe.admit_compute());

        // VmPolicy::FailClosed overrides even on KVM
        let (lvl_vm_fc, _) = compute_next_level_with_virt(
            ThermalLevel::Normal,
            None,
            75,
            false,
            10,
            true,
            VmPolicy::FailClosed,
            false,
        );
        assert_eq!(lvl_vm_fc, ThermalLevel::SensorBlind);

        let _ = fs::remove_dir_all(&vm_root);
        let _ = fs::remove_dir_all(&bm_root);
    }

    #[test]
    fn cpuinfo_hypervisor_flag_detects_virtualization() {
        let root = make_temp_dir("virt-cpuinfo");
        let sys = root.join("sys");
        let proc = root.join("proc");
        write_mock(
            &proc.join("cpuinfo"),
            "processor\t: 0\nflags\t\t: fpu sse avx2 hypervisor\n",
        );
        assert_eq!(detect_virtualization(&sys, &proc).as_deref(), Some("hypervisor"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn protected_os_daemons_and_desktop_ui_comms_are_never_throttlable() {
        for p in PROTECTED_PROCS {
            assert!(is_protected_process(p), "{} must be protected", p);
            assert!(!is_throttlable_worker(p), "{} must never be frozen", p);
            if p.len() > 15 {
                let trunc = &p[..15];
                assert!(
                    is_protected_process(trunc),
                    "15-byte truncated {} must be protected",
                    trunc
                );
                assert!(!is_throttlable_worker(trunc));
            }
        }
        assert!(is_throttlable_worker("llama-server"));
        assert!(is_throttlable_worker("rustc"));
        assert!(is_throttlable_worker("cargo"));
        assert!(!is_throttlable_worker("bash"));
        assert!(!is_throttlable_worker("node"));
        assert!(!is_throttlable_worker("ce-wayland-shel"));
        assert!(!is_throttlable_worker("ce-reverse-acce"));
        assert!(!is_throttlable_worker("ce-comms"));
        assert!(!is_throttlable_worker("xfwm4"));
    }

    #[test]
    fn proc_stat_parses_comm_with_spaces_and_parens() {
        let line = "4242 (Web Content (1)) S 1 4242 4242 0 -1 4194304 100 0 0 0 12 3 0 0 20 0 4 0 987654321 10000 500";
        let parsed = parse_proc_stat(line).unwrap();
        assert_eq!(parsed.0, "Web Content (1)");
        assert_eq!(parsed.1, 987654321);
    }

    #[test]
    fn toml_and_cli_charge_band_order_independent() {
        assert_eq!(parse_ceiling_toml("max_temp_celsius = 120\n"), Some(90));
        assert_eq!(parse_ceiling_toml("max_temp_celsius = 30\n"), Some(50));
        assert_eq!(
            parse_ceiling_toml("max_temp_celsius = 74 # cool\n"),
            Some(74)
        );

        let p = parse_power_toml(
            "ac_stable_hysteresis_secs = 25 # nairobi\ncharge_start_pct = 40\ncharge_end_pct = 80\npower_budget_watts = 65.5\nvm_policy = passthrough\n",
        );
        assert_eq!(p.ac_stable_hysteresis_secs, Some(25));
        assert_eq!(p.charge_start_pct, Some(40));
        assert_eq!(p.charge_end_pct, Some(80));
        assert_eq!(p.power_budget_watts, Some(65.5));
        assert_eq!(p.vm_policy.as_deref(), Some("passthrough"));

        // P2-01 regression: --charge-start 85 --charge-end 95 MUST yield 85..95, NOT 75..95!
        let args: Vec<String> = [
            "ce-thermald",
            "daemon",
            "--charge-start",
            "85",
            "--charge-end",
            "95",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let (_cmd, cfg, _once) = parse_cli_args(&args);
        assert_eq!((cfg.charge_band.start_pct, cfg.charge_band.end_pct), (85, 95));
    }

    // --- BatteryConserve & Nairobi Flicker (ms precision) ---

    #[test]
    fn battery_conserve_enters_immediately_and_survives_nairobi_power_flicker_ms_exact() {
        let mut gov = BatteryConserveGovernor::new(15);
        assert_eq!(gov.update_ms(true, false, 0), BatteryTransition::Inactive);
        assert!(!gov.active);

        assert_eq!(gov.update_ms(false, true, 10_000), BatteryTransition::Entered);
        assert!(gov.active);

        let pol = compute_effective_policy(ThermalLevel::Normal, gov.active, false, false);
        assert!(!pol.admit_compute);
        assert!(pol.freeze_batch_workers);
        assert!(pol.force_powersave);
        assert!(pol.disable_turbo);

        // Flicker #1: AC returns for 5s then drops
        assert_eq!(
            gov.update_ms(true, false, 15_000),
            BatteryTransition::WaitingAcStable {
                stable_secs: 0,
                required_secs: 15
            }
        );
        assert_eq!(
            gov.update_ms(true, false, 20_000),
            BatteryTransition::WaitingAcStable {
                stable_secs: 5,
                required_secs: 15
            }
        );
        assert_eq!(gov.update_ms(false, true, 21_000), BatteryTransition::Active);
        assert_eq!(gov.ac_stable_secs, 0);

        // Flicker #2: 14,999 ms is NOT enough (no early exit via floor quantization!)
        let _ = gov.update_ms(true, false, 30_500);
        assert_eq!(
            gov.update_ms(true, false, 45_499),
            BatteryTransition::WaitingAcStable {
                stable_secs: 14,
                required_secs: 15
            }
        );
        assert!(gov.active);

        // Exact 15,000 ms -> Exited!
        assert_eq!(gov.update_ms(true, false, 45_500), BatteryTransition::Exited);
        assert!(!gov.active);
    }

    // --- P0 THERM-P0-04: Cgroup-Scoped SIGSTOP, Persistent frozen_pids & Startup Recovery ---

    static SIGNAL_LOG: Mutex<Vec<(i32, i32)>> = Mutex::new(Vec::new());
    static FAIL_SIGCONT_ONCE: AtomicBool = AtomicBool::new(false);

    fn mock_verified_signaler(
        proc_root: &Path,
        pid: i32,
        sig: i32,
        expected_start: u64,
        require_cgroup: bool,
    ) -> Result<(), i32> {
        if !verify_pid_identity(proc_root, pid, expected_start, require_cgroup) {
            return Err(ESRCH_ERRNO);
        }
        if sig == SIGCONT && FAIL_SIGCONT_ONCE.swap(false, Ordering::SeqCst) {
            return Err(1); // transient EPERM
        }
        if let Ok(mut g) = SIGNAL_LOG.lock() {
            g.push((pid, sig));
        }
        Ok(())
    }

    #[test]
    fn cgroup_scoped_sigstop_persists_frozen_pids_recovers_on_restart_and_retries_failed_thaw() {
        let root = make_temp_dir("enforcer-r3");
        let sysfs = root.join("sys");
        let proc = root.join("proc");
        let cgroup = root.join("cgroup");
        let frozen_path = root.join("run/thermal-frozen.json");

        // Mock CPU0 cpufreq + intel_pstate
        write_mock(&sysfs.join("devices/system/cpu/intel_pstate/no_turbo"), "0");
        write_mock(&sysfs.join("devices/system/cpu/cpu0/cpufreq/scaling_governor"), "schedutil");
        write_mock(
            &sysfs.join("devices/system/cpu/cpu0/cpufreq/scaling_available_governors"),
            "powersave schedutil performance",
        );
        write_mock(&sysfs.join("devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq"), "4000000");
        write_mock(&sysfs.join("devices/system/cpu/cpu0/cpufreq/cpuinfo_min_freq"), "800000");
        write_mock(&sysfs.join("devices/system/cpu/cpu0/cpufreq/scaling_max_freq"), "4000000");
        write_mock(&cgroup.join("ce-compute.slice/cpu.max"), "max 100000");

        // PID 5001: llama-server in ce-compute.slice -> MUST be frozen
        write_mock(
            &proc.join("5001/stat"),
            "5001 (llama-server) R 1 5001 5001 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 111111 0 0",
        );
        write_mock(
            &proc.join("5001/cgroup"),
            "0::/ce-compute.slice/ce-gpu-fabric.service\n",
        );

        // PID 5002: rustc in ce-build.slice -> MUST be frozen
        write_mock(
            &proc.join("5002/stat"),
            "5002 (rustc) R 1 5002 5002 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 222222 0 0",
        );
        write_mock(
            &proc.join("5002/cgroup"),
            "0::/ce-build.slice/ce-build-node.service\n",
        );

        // PID 5003: interactive developer `cargo` in user-1000.slice -> MUST NOT be frozen!
        write_mock(
            &proc.join("5003/stat"),
            "5003 (cargo) R 1 5003 5003 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 333333 0 0",
        );
        write_mock(
            &proc.join("5003/cgroup"),
            "0::/user.slice/user-1000.slice/session-1.scope\n",
        );

        // PID 5004: protected ce-comms even if placed in ce-agent.slice -> MUST NOT be frozen!
        write_mock(
            &proc.join("5004/stat"),
            "5004 (ce-comms) S 1 5004 5004 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 444444 0 0",
        );
        write_mock(
            &proc.join("5004/cgroup"),
            "0::/ce-agent.slice/ce-comms.service\n",
        );

        SIGNAL_LOG.lock().unwrap().clear();
        let mut enf = ThrottleEnforcer::with_roots(
            false,
            sysfs.clone(),
            proc.clone(),
            cgroup.clone(),
            frozen_path.clone(),
        )
        .with_signal_fn(mock_verified_signaler);

        // Enter BatteryConserve -> freezes ONLY 5001 & 5002, persists thermal-frozen.json!
        let bc = compute_effective_policy(ThermalLevel::Normal, true, false, false);
        let _ = enf.apply_policy(bc, Some(48.0), &[]);
        assert_eq!(enf.frozen_count(), 2);
        let sent = SIGNAL_LOG.lock().unwrap().clone();
        assert!(sent.contains(&(5001, SIGSTOP)));
        assert!(sent.contains(&(5002, SIGSTOP)));
        assert!(!sent.iter().any(|&(pid, _)| pid == 5003 || pid == 5004));

        // Verify atomic persistence to /run/ce-os/thermal-frozen.json
        let persisted = fs::read_to_string(&frozen_path).unwrap();
        let parsed = parse_frozen_pids(&persisted);
        assert_eq!(parsed, vec![(5001, 111111), (5002, 222222)]);

        // Simulate daemon crash/SIGKILL (drop enf without restore_on_exit!)
        drop(enf);

        // Simulate PID reuse on 5002 BEFORE restarted daemon comes up!
        write_mock(
            &proc.join("5002/stat"),
            "5002 (bash) S 1 5002 5002 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 999999 0 0",
        );

        // Restarted daemon loads thermal-frozen.json & auto-thaws 5001 (skips reused 5002)!
        // First, inject a transient SIGCONT failure to verify PID is retained and retried!
        SIGNAL_LOG.lock().unwrap().clear();
        FAIL_SIGCONT_ONCE.store(true, Ordering::SeqCst);
        let mut restarted = ThrottleEnforcer::with_roots(
            false,
            sysfs.clone(),
            proc.clone(),
            cgroup.clone(),
            frozen_path.clone(),
        )
        .with_signal_fn(mock_verified_signaler);
        let thawed1 = restarted.recover_orphaned_frozen_on_startup();
        assert_eq!(thawed1, 0);
        assert_eq!(
            restarted.frozen_count(),
            1,
            "PID 5001 must be retained on transient SIGCONT failure"
        );

        // Next thaw succeeds and clears thermal-frozen.json!
        let thawed2 = restarted.thaw_all_frozen();
        assert_eq!(thawed2, 1);
        assert_eq!(restarted.frozen_count(), 0);
        assert_eq!(*SIGNAL_LOG.lock().unwrap(), vec![(5001, SIGCONT)]);
        let persisted_after = fs::read_to_string(&frozen_path).unwrap();
        assert!(parse_frozen_pids(&persisted_after).is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    // --- P1 THERM-R2-P1-01: Ignore scope == "Device" (wireless mouse/headset) ---

    #[test]
    fn peripheral_device_battery_never_triggers_battery_conserve_or_pollutes_pct() {
        let sysfs = make_temp_dir("scope-device");
        // Plugged-in AC laptop with 80% system battery (Not charging)
        write_mock(&sysfs.join("class/power_supply/AC/type"), "Mains\n");
        write_mock(&sysfs.join("class/power_supply/AC/online"), "1\n");
        write_mock(&sysfs.join("class/power_supply/BAT0/type"), "Battery\n");
        write_mock(&sysfs.join("class/power_supply/BAT0/scope"), "System\n");
        write_mock(&sysfs.join("class/power_supply/BAT0/status"), "Not charging\n");
        write_mock(&sysfs.join("class/power_supply/BAT0/capacity"), "80\n");

        // Wireless Logitech mouse with scope=Device and status=Discharging at 15%!
        write_mock(&sysfs.join("class/power_supply/hidpp_battery_0/type"), "Battery\n");
        write_mock(&sysfs.join("class/power_supply/hidpp_battery_0/scope"), "Device\n");
        write_mock(&sysfs.join("class/power_supply/hidpp_battery_0/status"), "Discharging\n");
        write_mock(&sysfs.join("class/power_supply/hidpp_battery_0/capacity"), "15\n");

        let mut rapl = RaplTracker::new();
        let probe = probe_hardware_from_sysfs(&sysfs, ChargeBandConfig::default(), &mut rapl, 1.0, vec![]);
        assert!(probe.ac_online);
        assert!(!probe.battery_discharging, "mouse discharging must NOT set battery_discharging");
        assert!(!probe.on_battery, "mouse discharging must NOT trigger on_battery");
        assert_eq!(probe.battery_pct, Some(80), "mouse capacity must NOT pollute system battery_pct");

        let mut gov = BatteryConserveGovernor::new(15);
        assert_eq!(
            gov.update_ms(probe.ac_online, probe.battery_discharging, 1000),
            BatteryTransition::Inactive
        );
        assert!(!gov.active);

        let _ = fs::remove_dir_all(&sysfs);
    }

    // --- P1 THERM-R2-P1-03: APU double-counting, RAPL wraparound 0W, PowerBudget None hold ---

    #[test]
    fn apu_wattage_does_not_double_count_and_rapl_missing_max_range_skips_wrap() {
        let sysfs = make_temp_dir("apu-rapl-wrap");
        write_mock(&sysfs.join("class/power_supply/AC/type"), "Mains\n");
        write_mock(&sysfs.join("class/power_supply/AC/online"), "1\n");

        // AMD Ryzen APU: RAPL reports 30W package, amdgpu hwmon ALSO reports 28W package (no power1_cap_max >= 65W)
        write_mock(&sysfs.join("class/hwmon/hwmon0/name"), "amdgpu\n");
        write_mock(&sysfs.join("class/hwmon/hwmon0/power1_average"), "28000000\n");
        // Power supply hwmon mirror (must be skipped!)
        write_mock(&sysfs.join("class/hwmon/hwmon1/name"), "BAT0\n");
        write_mock(&sysfs.join("class/hwmon/hwmon1/power1_input"), "25000000\n");

        // RAPL without max_energy_range_uj (defaults to 0)
        write_mock(&sysfs.join("class/powercap/intel-rapl:0/energy_uj"), "100000000\n");

        let mut rapl = RaplTracker::new();
        let _ = probe_hardware_from_sysfs(&sysfs, ChargeBandConfig::default(), &mut rapl, 10.0, vec![]);

        // +2s, +60M uJ => 30.0W RAPL -> must NOT double-count with 28W amdgpu APU (= 30.0W, not 58W!)
        write_mock(&sysfs.join("class/powercap/intel-rapl:0/energy_uj"), "160000000\n");
        let p1 = probe_hardware_from_sysfs(&sysfs, ChargeBandConfig::default(), &mut rapl, 12.0, vec![]);
        assert_eq!(p1.watts_now, Some(30.0));

        // Counter wraps backwards with missing max_energy_range_uj -> must NOT emit 0.0W!
        write_mock(&sysfs.join("class/powercap/intel-rapl:0/energy_uj"), "5000000\n");
        let rapl_only = rapl.sample_watts(&sysfs, 14.0);
        assert_eq!(rapl_only, None, "wrapped RAPL with max_range==0 must return None, not 0.0W");

        let _ = fs::remove_dir_all(&sysfs);
    }

    #[test]
    fn power_budget_holds_hysteresis_across_transient_none_ticks() {
        let mut bg = PowerBudgetGovernor::new(Some(40.0));
        bg.update(Some(48.0));
        assert!(bg.exceeded);
        assert!(bg.severe);

        // 1..3 transient None ticks MUST hold prior hysteresis state!
        bg.update(None);
        assert!(bg.exceeded);
        assert!(bg.severe);
        bg.update(None);
        assert!(bg.exceeded);
        bg.update(None);
        assert!(bg.exceeded);

        // 4th consecutive None clears safely
        bg.update(None);
        assert!(!bg.exceeded);
        assert!(!bg.severe);
    }

    // --- P1 THERM-P1-01: Bounded NVIDIA GPU CSV Parsing & Temp/Wattage Integration ---

    #[test]
    fn nvidia_smi_csv_parses_temp_watts_and_feeds_thermal_governor() {
        let csv = "0, 84, 112.45, 115.00, 50.00, 115.00\n1, 61, [N/A], [Not Supported], [N/A], [N/A]\n";
        let gpus = parse_nvidia_smi_csv(csv);
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].index, 0);
        assert_eq!(gpus[0].temp_c, 84.0);
        assert_eq!(gpus[0].power_draw_w, Some(112.45));
        assert_eq!(gpus[1].power_draw_w, None);

        let sysfs = make_temp_dir("nvidia-feed");
        write_mock(&sysfs.join("class/thermal/thermal_zone0/temp"), "52000\n");
        write_mock(&sysfs.join("class/thermal/thermal_zone0/type"), "x86_pkg_temp\n");
        let mut rapl = RaplTracker::new();
        let probe = probe_hardware_from_sysfs(&sysfs, ChargeBandConfig::default(), &mut rapl, 1.0, gpus);
        assert_eq!(probe.max_temp_c, Some(84.0), "84C NVIDIA GPU must dominate max_temp_c");
        assert_eq!(probe.watts_now, Some(112.45));
        let (lvl, _) = compute_next_level(ThermalLevel::Normal, probe.max_temp_c, 75, false, 0);
        assert_eq!(lvl, ThermalLevel::Critical);
        let _ = fs::remove_dir_all(&sysfs);
    }

    // --- Charge-Band Tests ---

    #[test]
    fn charge_band_enforces_40_80_on_mock_sysfs_and_handles_write_order_and_idempotency() {
        let sysfs = make_temp_dir("charge-band");
        let bat0 = sysfs.join("class/power_supply/BAT0");
        write_mock(&bat0.join("type"), "Battery\n");
        write_mock(&bat0.join("status"), "Charging\n");
        write_mock(&bat0.join("capacity"), "72\n");
        write_mock(&bat0.join("charge_control_start_threshold"), "0\n");
        write_mock(&bat0.join("charge_control_end_threshold"), "100\n");

        let cfg = ChargeBandConfig::default();
        let (st, actions) = enforce_charge_band(&sysfs, cfg, false);
        assert!(st.supported && st.enforced);
        assert_eq!((st.actual_start_pct, st.actual_end_pct), (Some(40), Some(80)));
        assert_eq!(actions, vec!["charge_band:BAT0=40..80%".to_string()]);

        let (st2, actions2) = enforce_charge_band(&sysfs, cfg, false);
        assert!(st2.enforced && actions2.is_empty());

        assert_eq!(
            power::choose_threshold_write_order(Some(95), Some(100), cfg),
            power::ThresholdWriteOrder::StartFirst
        );
        assert_eq!(
            power::choose_threshold_write_order(Some(10), Some(30), cfg),
            power::ThresholdWriteOrder::EndFirst
        );
        let _ = fs::remove_dir_all(&sysfs);
    }

    #[test]
    fn charge_band_handles_end_only_and_unsupported_laptops_cleanly() {
        let sysfs_end = make_temp_dir("charge-band-end-only");
        let bat0 = sysfs_end.join("class/power_supply/BAT0");
        write_mock(&bat0.join("type"), "Battery\n");
        write_mock(&bat0.join("charge_control_end_threshold"), "100\n");

        let (st, actions) = enforce_charge_band(&sysfs_end, ChargeBandConfig::default(), false);
        assert!(st.supported && st.enforced && st.actual_end_pct == Some(80) && actions.len() == 1);
        let _ = fs::remove_dir_all(&sysfs_end);

        let sysfs_none = make_temp_dir("charge-band-unsupported");
        let bat_u = sysfs_none.join("class/power_supply/BAT0");
        write_mock(&bat_u.join("type"), "Battery\n");
        write_mock(&bat_u.join("capacity"), "90\n");
        let (st_u, actions_u) =
            enforce_charge_band(&sysfs_none, ChargeBandConfig::default(), false);
        assert!(!st_u.supported && !st_u.enforced && actions_u.is_empty());
        let _ = fs::remove_dir_all(&sysfs_none);
    }

    #[test]
    fn mock_sysfs_probes_watts_battery_pct_usbc_pd_and_rapl_wraparound() {
        let sysfs = make_temp_dir("power-probe");
        write_mock(&sysfs.join("class/thermal/thermal_zone0/temp"), "54000\n");
        write_mock(&sysfs.join("class/thermal/thermal_zone0/type"), "x86_pkg_temp\n");
        write_mock(&sysfs.join("class/hwmon/hwmon0/name"), "nct6775\n");
        write_mock(&sysfs.join("class/hwmon/hwmon0/temp2_input"), "127000\n");
        write_mock(&sysfs.join("class/hwmon/hwmon0/temp2_fault"), "1\n");

        write_mock(&sysfs.join("class/power_supply/USBC0/type"), "USB_PD_DRP\n");
        write_mock(&sysfs.join("class/power_supply/USBC0/online"), "0\n");
        write_mock(&sysfs.join("class/power_supply/BAT0/type"), "Battery\n");
        write_mock(&sysfs.join("class/power_supply/BAT0/status"), "Discharging\n");
        write_mock(&sysfs.join("class/power_supply/BAT0/capacity"), "63\n");
        write_mock(&sysfs.join("class/power_supply/BAT0/power_now"), "24500000\n");

        let mut rapl = RaplTracker::new();
        let probe = probe_hardware_from_sysfs(&sysfs, ChargeBandConfig::default(), &mut rapl, 1.0, vec![]);
        assert_eq!(probe.max_temp_c, Some(54.0));
        assert!(!probe.ac_online && probe.on_battery && probe.battery_discharging);
        assert_eq!(probe.battery_pct, Some(63));
        assert_eq!(probe.watts_now, Some(24.5));

        write_mock(&sysfs.join("class/power_supply/USBC0/online"), "1\n");
        write_mock(&sysfs.join("class/power_supply/BAT0/status"), "Not charging\n");
        write_mock(&sysfs.join("class/power_supply/BAT0/power_now"), "0\n");
        write_mock(&sysfs.join("class/powercap/intel-rapl:0/energy_uj"), "100000000\n");
        write_mock(&sysfs.join("class/powercap/intel-rapl:0/max_energy_range_uj"), "200000000\n");
        let _ = probe_hardware_from_sysfs(&sysfs, ChargeBandConfig::default(), &mut rapl, 10.0, vec![]);
        write_mock(&sysfs.join("class/powercap/intel-rapl:0/energy_uj"), "20000000\n");
        let probe2 = probe_hardware_from_sysfs(&sysfs, ChargeBandConfig::default(), &mut rapl, 14.0, vec![]);
        assert!(probe2.ac_online && !probe2.on_battery && probe2.watts_now == Some(30.0));

        let _ = fs::remove_dir_all(&sysfs);
    }

    #[test]
    fn atomic_write_and_json_telemetry_export_all_power_and_virt_fields() {
        let dir = make_temp_dir("json-snap");
        let path = dir.join("state.json");
        let snap = ThermalSnapshot {
            version: "0.2.1",
            level: ThermalLevel::Warm,
            max_temp_c: Some(68.4),
            effective_ceiling_c: 75,
            virtualized: false,
            virt_kind: None,
            host_managed_thermal: false,
            on_battery: true,
            ac_online: false,
            battery_discharging: true,
            battery_pct: Some(58),
            battery_conserve_active: true,
            ac_stable_secs: 0,
            ac_stable_hysteresis_secs: 15,
            watts_now: Some(19.75),
            power_budget_watts: Some(45.0),
            power_budget_exceeded: false,
            charge_band: ChargeBandStatus {
                target_start_pct: 40,
                target_end_pct: 80,
                actual_start_pct: Some(40),
                actual_end_pct: Some(80),
                supported: true,
                enforced: true,
                batteries: vec!["BAT0".to_string()],
            },
            fan_rpm: Some(3200),
            admit_compute: false,
            compute_cpu_quota_pct: 25,
            freq_cap_pct: 70,
            turbo_disabled: true,
            frozen_pids: 2,
            sensors: vec![SensorReading {
                name: "thermal_zone0:x86_pkg_temp".to_string(),
                temp_c: 68.4,
            }],
            actions_taken: vec!["battery_conserve->on".to_string()],
            updated_unix: 1797436000,
            uptime_s: 42,
        };
        let j = snapshot_to_json(&snap);
        assert!(j.contains("\"ce_uri\":\"ce://thermal/governor\""));
        assert!(j.contains("\"virtualized\":false"));
        assert!(j.contains("\"watts_now\":19.75"));
        assert!(j.contains("\"ac_online\":false"));
        assert!(j.contains("\"battery_pct\":58"));
        assert!(j.contains("\"battery_conserve_active\":true"));
        assert!(j.contains("\"power_budget_watts\":45.00"));
        assert!(j.contains("\"admit_compute\":false"));
        write_file_atomic(&path, &j).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap().trim(), j);
        let _ = fs::remove_dir_all(&dir);
    }

    // --- Comprehensive Power-Off Prohibition Regression Test over boot-custom/ ---

    fn walk_files_rec(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if p.is_dir() {
                if matches!(name.as_str(), "target" | "out" | "bin" | ".git" | "previews") {
                    continue;
                }
                walk_files_rec(&p, out);
            } else {
                out.push(p);
            }
        }
    }

    #[test]
    fn invariant_boot_custom_never_invokes_host_power_off_or_halt_or_sysrq() {
        let p_word = ["power", "off"].concat();
        let forbidden_phrases = [
            ["systemctl", " ", &p_word].concat(),
            ["systemctl", " --force ", &p_word].concat(),
            ["systemctl", " -f ", &p_word].concat(),
            ["systemctl", " ", "halt"].concat(),
            ["/sbin/", &p_word].concat(),
            ["/usr/sbin/", &p_word].concat(),
            ["shutdown", " -h"].concat(),
            ["shutdown", " -P"].concat(),
            ["halt", " -p"].concat(),
            ["/proc/sysrq", "-trigger"].concat(),
            ["LINUX_REBOOT_CMD_", "POWER", "_OFF"].concat(),
            format!("Command::new(\"{}\")", p_word),
            format!("exec {}", p_word),
        ];

        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let boot_custom_dir = manifest_dir
            .parent()
            .expect("thermal crate lives under boot-custom/");
        let mut files = Vec::new();
        walk_files_rec(boot_custom_dir, &mut files);
        assert!(!files.is_empty());

        let mut violations = Vec::new();
        for f in files {
            let ext = f.extension().and_then(|e| e.to_str()).unwrap_or("");
            if matches!(ext, "png" | "svg" | "pf2" | "xpm" | "lock" | "bin") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&f) else {
                continue;
            };
            for (idx, line) in text.lines().enumerate() {
                let lower = line.to_ascii_lowercase();
                for pat in &forbidden_phrases {
                    if lower.contains(&pat.to_ascii_lowercase()) {
                        violations.push(format!(
                            "{}:{}: forbidden '{}': {}",
                            f.display(),
                            idx + 1,
                            pat,
                            line.trim()
                        ));
                    }
                }
            }
        }
        assert!(
            violations.is_empty(),
            "Power-off prohibition invariant violated in boot-custom/:\n{}",
            violations.join("\n")
        );
    }

    #[test]
    fn probe_dry_run_does_not_clobber_existing_state_file() {
        let dir = make_temp_dir("probe-no-clobber");
        let state = dir.join("thermal-state.json");
        fs::write(&state, "{\"sentinel\":\"keep-live-state\"}\n").unwrap();

        let cfg = ThermalConfig {
            dry_run: true,
            state_path: state.clone(),
            backup_state_path: dir.join("backup.json"),
            frozen_state_path: dir.join("frozen.json"),
            state_path_explicit: false,
            sysfs_root: dir.join("empty-sys"),
            proc_root: dir.join("empty-proc"),
            ..ThermalConfig::default()
        };
        let rc = run_daemon(cfg, true, true);
        assert_eq!(rc, 0);
        assert_eq!(
            fs::read_to_string(&state).unwrap(),
            "{\"sentinel\":\"keep-live-state\"}\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn http_telemetry_endpoint_serves_readonly_json() {
        let shared = Arc::new(Mutex::new(
            "{\"ok\":true,\"ce_uri\":\"ce://thermal/governor\",\"battery_conserve_active\":false}"
                .to_string(),
        ));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let s_clone = Arc::clone(&shared);
        let h = thread::spawn(move || {
            for _ in 0..3 {
                let (stream, _) = listener.accept().unwrap();
                handle_http_client(stream, &s_clone);
            }
        });

        let req = |line: &str| -> String {
            let mut c = TcpStream::connect(addr).unwrap();
            c.write_all(format!("{} HTTP/1.1\r\nHost: localhost\r\n\r\n", line).as_bytes())
                .unwrap();
            let mut out = String::new();
            c.read_to_string(&mut out).unwrap();
            out
        };

        assert!(req("GET /api/thermal").starts_with("HTTP/1.1 200 OK"));
        assert!(req("POST /api/thermal").starts_with("HTTP/1.1 405 Method Not Allowed"));
        assert!(req("GET /unknown").starts_with("HTTP/1.1 404 Not Found"));
        h.join().unwrap();
    }
}
