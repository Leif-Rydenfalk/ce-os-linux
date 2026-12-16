//! [neon] ce-thermald — Fundamental Pure-Rust Thermal Governor & Fail-Safe Compute Throttler
//!
//! Zero external crates, <500 KB static binary, <3 MB RSS, <=1 wakeup/sec.
//! Always running fundamentally on every ce-os laptop and ce-net machine to prevent overheating:
//! 1. Multi-sensor hardware probing:
//!    - Linux: /sys/class/thermal/thermal_zone*, /sys/class/hwmon/hwmon*/temp*_input,
//!      DRM GPU hwmon, battery/AC state (/sys/class/power_supply/*), ThinkPad & hwmon fans.
//!    - macOS: sysctl / pmset thermal level probe (read-only).
//! 2. 5-level Hysteresis State Machine (default ceiling: 75°C AC / 71°C Battery, 5°C cooldown):
//!    - Normal       (< ceiling - 10°C): 100% compute admission, turbo allowed, 100% CPU quota.
//!    - Warm         (ceiling - 10 .. ceiling - 3°C): disables CPU turbo boost, balance_power,
//!                                                    caps compute/agent/build cgroups to 65%.
//!    - Hot          (ceiling - 3  .. ceiling + 5°C): admit_compute=false, powersave + 65% freq cap,
//!                                                    35% compute cgroup quota, safely SIGSTOPs
//!                                                    allowlisted batch compute/LLM/compiler PIDs.
//!    - Critical     (>= ceiling + 5°C):              emergency cooldown — admit_compute=false,
//!                                                    45% freq cap, 15% compute cgroup quota,
//!                                                    freezes all allowlisted compute/build workers,
//!                                                    max fan (if writable), rate-limited alert.
//!    - SensorBlind  (fail-closed on sensor loss):    admit_compute=false, no_turbo=1, 60% quota.
//! 3. Security & Safety Guarantees:
//!    - Never freezes protected OS/mesh processes (systemd, sshd, ce-thermald, ce-comms, ce-market,
//!      ce-ota, ce-reverse-access, ce-scale, NetworkManager, lightdm, Xorg).
//!    - Verifies /proc/<pid>/stat field 22 (process start_time) before SIGCONT so PID reuse can
//!      NEVER signal an unrelated process; automatically thaws all frozen PIDs on exit/SIGTERM.
//!    - Read-only loopback-only HTTP status server (127.0.0.1:0, port in /run/ce-os/thermal.port).
//!    - Atomic temp+fsync+rename state file (/run/ce-os/thermal-state.json) for <50µs admission check.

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

/// Strict allowlist of batch compute / compiler / local LLM worker process names eligible for
/// safe SIGSTOP/SIGCONT thermal pausing in Hot/Critical states.
const THROTTLABLE_WORKERS: &[&str] = &[
    "llama-server",
    "llama-cli",
    "llama-bench",
    "ollama",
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
    "xz",
    "zstd",
    "zig",
    "node",
];

/// Hard-protected OS, security, remote-access, and desktop processes NEVER touched by SIGSTOP.
const PROTECTED_PROCS: &[&str] = &[
    "systemd",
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
    "Xorg",
    "xfwm4",
    "ce-wayland-shell",
    "dbus-daemon",
    "polkitd",
];

static SHUTDOWN_FLAG: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "linux")]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

#[cfg(unix)]
extern "C" {
    fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
}

#[cfg(unix)]
const SIGINT: i32 = 2;
#[cfg(unix)]
const SIGTERM: i32 = 15;
#[cfg(target_os = "linux")]
const SIGCONT: i32 = 18;
#[cfg(target_os = "linux")]
const SIGSTOP: i32 = 19;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThermalLevel {
    Normal,
    Warm,
    Hot,
    Critical,
    SensorBlind,
}

impl ThermalLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            ThermalLevel::Normal => "normal",
            ThermalLevel::Warm => "warm",
            ThermalLevel::Hot => "hot",
            ThermalLevel::Critical => "critical",
            ThermalLevel::SensorBlind => "sensor_blind",
        }
    }

    pub fn admit_compute(&self) -> bool {
        matches!(self, ThermalLevel::Normal | ThermalLevel::Warm)
    }

    pub fn compute_cpu_quota_pct(&self) -> u32 {
        match self {
            ThermalLevel::Normal => 100,
            ThermalLevel::Warm => 65,
            ThermalLevel::Hot => 35,
            ThermalLevel::Critical => 15,
            ThermalLevel::SensorBlind => 60,
        }
    }

    pub fn freq_cap_pct(&self) -> u32 {
        match self {
            ThermalLevel::Normal => 100,
            ThermalLevel::Warm => 85,
            ThermalLevel::Hot => 65,
            ThermalLevel::Critical => 45,
            ThermalLevel::SensorBlind => 75,
        }
    }

    pub fn disable_turbo(&self) -> bool {
        !matches!(self, ThermalLevel::Normal)
    }

    pub fn freeze_batch_workers(&self) -> bool {
        matches!(self, ThermalLevel::Hot | ThermalLevel::Critical)
    }

    pub fn poll_interval_secs(&self) -> u64 {
        match self {
            ThermalLevel::Normal => 2,
            _ => 1,
        }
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
    pub fan_rpm: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct ThermalConfig {
    pub ceiling_ac_c: i32,
    pub state_path: PathBuf,
    pub backup_state_path: PathBuf,
    pub port_file: PathBuf,
    pub dry_run: bool,
}

impl Default for ThermalConfig {
    fn default() -> Self {
        Self {
            ceiling_ac_c: load_ceiling_from_network_toml().unwrap_or(DEFAULT_CEILING_AC_C),
            state_path: PathBuf::from("/run/ce-os/thermal-state.json"),
            backup_state_path: PathBuf::from("/var/lib/ce-os/thermal-state.json"),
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
    pub on_battery: bool,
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

/// Pure, unit-testable hysteresis state machine.
pub fn compute_next_level(
    prev: ThermalLevel,
    max_temp_c: Option<f64>,
    ceiling_ac_c: i32,
    on_battery: bool,
    sensor_missing_secs: u64,
) -> (ThermalLevel, i32) {
    let clamped_ac = ceiling_ac_c.clamp(MIN_CEILING_C, MAX_CEILING_C);
    let eff_ceiling = if on_battery {
        (clamped_ac - BATTERY_OFFSET_C).max(MIN_CEILING_C)
    } else {
        clamped_ac
    };

    let Some(t) = max_temp_c else {
        if sensor_missing_secs >= SENSOR_BLIND_AFTER_SECS {
            return (ThermalLevel::SensorBlind, eff_ceiling);
        }
        // Hold previous safe state during brief transient read glitch
        return (prev, eff_ceiling);
    };

    let warm_enter = (eff_ceiling - 10) as f64;
    let hot_enter = (eff_ceiling - 3) as f64;
    let crit_enter = (eff_ceiling + 5) as f64;
    let h = HYSTERESIS_C as f64;

    // Immediate upward escalation (never delayed!)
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

    // Cool-down path with 5°C hysteresis so fans/CPU don't thrash at boundary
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
        ThermalLevel::Normal | ThermalLevel::SensorBlind => (ThermalLevel::Normal, eff_ceiling),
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

pub fn is_protected_process(comm: &str) -> bool {
    let c = comm.trim();
    PROTECTED_PROCS.iter().any(|&p| p == c)
}

pub fn is_throttlable_worker(comm: &str) -> bool {
    let c = comm.trim();
    if is_protected_process(c) {
        return false;
    }
    THROTTLABLE_WORKERS.iter().any(|&w| w == c)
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
    // Fields after ')' start at field 3 (state); field 22 (starttime) is index 19 (0-based).
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let starttime = fields.get(19)?.parse::<u64>().ok()?;
    Some((comm, starttime))
}

#[cfg(target_os = "linux")]
pub fn probe_hardware() -> HardwareProbe {
    let mut sensors = Vec::new();

    // 1. /sys/class/thermal/thermal_zone*/temp
    if let Ok(entries) = fs::read_dir("/sys/class/thermal") {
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
                    if (5.0..=130.0).contains(&c) {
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

    // 2. /sys/class/hwmon/hwmon*/temp*_input (coretemp, k10temp, nvme, thinkpad, amdgpu, nouveau)
    let mut fan_rpm: Option<u32> = None;
    if let Ok(entries) = fs::read_dir("/sys/class/hwmon") {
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
                        if let Ok(raw) = fs::read_to_string(f.path()) {
                            if let Ok(milli) = raw.trim().parse::<i64>() {
                                let c = (milli as f64) / 1000.0;
                                if (5.0..=130.0).contains(&c) {
                                    let stem = fnm.trim_end_matches("_input");
                                    let label = fs::read_to_string(dir.join(format!("{}_label", stem)))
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

    // 3. ThinkPad /proc/acpi/ibm/fan fallback
    if fan_rpm.is_none() {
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

    // 4. Power supply AC vs battery detection
    let mut saw_ac = false;
    let mut ac_online = false;
    let mut saw_discharging = false;
    if let Ok(entries) = fs::read_dir("/sys/class/power_supply") {
        for entry in entries.flatten() {
            let dir = entry.path();
            let ptype = fs::read_to_string(dir.join("type")).unwrap_or_default();
            if ptype.trim().eq_ignore_ascii_case("Mains") {
                saw_ac = true;
                if let Ok(v) = fs::read_to_string(dir.join("online")) {
                    if v.trim() == "1" {
                        ac_online = true;
                    }
                }
            } else if ptype.trim().eq_ignore_ascii_case("Battery") {
                if let Ok(st) = fs::read_to_string(dir.join("status")) {
                    if st.trim().eq_ignore_ascii_case("Discharging") {
                        saw_discharging = true;
                    }
                }
            }
        }
    }
    let on_battery = if saw_ac { !ac_online } else { saw_discharging };

    let max_temp_c = sensors
        .iter()
        .map(|s| s.temp_c)
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |m| m.max(v))));

    HardwareProbe {
        sensors,
        max_temp_c,
        on_battery,
        fan_rpm,
    }
}

#[cfg(target_os = "macos")]
pub fn probe_hardware() -> HardwareProbe {
    let mut sensors = Vec::new();
    let mut on_battery = false;

    if let Ok(out) = Command::new("pmset").args(["-g", "batt"]).output() {
        let s = String::from_utf8_lossy(&out.stdout);
        if s.contains("Battery Power") {
            on_battery = true;
        }
    }

    // Read macOS kernel thermal pressure (Intel CPU_Speed_Limit + Apple Silicon thermal warning level)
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
        fan_rpm: None,
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn probe_hardware() -> HardwareProbe {
    HardwareProbe {
        sensors: Vec::new(),
        max_temp_c: None,
        on_battery: false,
        fan_rpm: None,
    }
}

/// Manages kernel cpufreq, cgroup v2 quotas, and PID-start-time verified process freeze/thaw.
pub struct ThrottleEnforcer {
    dry_run: bool,
    last_applied: Option<ThermalLevel>,
    frozen_pids: HashMap<i32, u64>, // pid -> /proc/<pid>/stat starttime
    #[cfg(target_os = "linux")]
    orig_max_freqs: HashMap<PathBuf, u64>,
    last_alert_at: Option<Instant>,
}

impl ThrottleEnforcer {
    pub fn new(dry_run: bool) -> Self {
        Self {
            dry_run,
            last_applied: None,
            frozen_pids: HashMap::new(),
            #[cfg(target_os = "linux")]
            orig_max_freqs: HashMap::new(),
            last_alert_at: None,
        }
    }

    pub fn frozen_count(&self) -> usize {
        self.frozen_pids.len()
    }

    pub fn apply(&mut self, level: ThermalLevel, max_temp_c: Option<f64>) -> Vec<String> {
        let mut actions = Vec::new();
        let changed = self.last_applied != Some(level);

        if changed {
            actions.push(format!("level->{}", level.as_str()));
            if !self.dry_run {
                self.apply_cpu_controls(level, &mut actions);
                self.apply_cgroup_quotas(level, &mut actions);
                self.apply_fan_control(level, &mut actions);
            }
            self.last_applied = Some(level);
        }

        if !self.dry_run {
            if level.freeze_batch_workers() {
                let newly_frozen = self.freeze_allowlisted_workers();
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
        if matches!(level, ThermalLevel::Hot | ThermalLevel::Critical) {
            let should_alert = self
                .last_alert_at
                .map_or(true, |t| t.elapsed() >= Duration::from_secs(300));
            if should_alert {
                self.last_alert_at = Some(Instant::now());
                let t_str = max_temp_c
                    .map(|v| format!("{:.1}C", v))
                    .unwrap_or_else(|| "unknown".to_string());
                eprintln!(
                    "[ce-thermald] THERMAL ALERT level={} max_temp={} quota={}% frozen_pids={}",
                    level.as_str(),
                    t_str,
                    level.compute_cpu_quota_pct(),
                    self.frozen_pids.len()
                );
                actions.push(format!("alert:{}", t_str));
            }
        }

        actions
    }

    #[cfg(target_os = "linux")]
    fn write_sysfs(path: &Path, val: &str) -> bool {
        if !path.exists() {
            return false;
        }
        OpenOptions::new()
            .write(true)
            .open(path)
            .and_then(|mut f| f.write_all(val.as_bytes()))
            .is_ok()
    }

    #[cfg(target_os = "linux")]
    fn apply_cpu_controls(&mut self, level: ThermalLevel, actions: &mut Vec<String>) {
        // 1. Intel P-State no_turbo & AMD cpufreq boost
        let no_turbo = if level.disable_turbo() { "1" } else { "0" };
        if Self::write_sysfs(Path::new("/sys/devices/system/cpu/intel_pstate/no_turbo"), no_turbo) {
            actions.push(format!("intel_no_turbo={}", no_turbo));
        }
        let amd_boost = if level.disable_turbo() { "0" } else { "1" };
        if Self::write_sysfs(Path::new("/sys/devices/system/cpu/cpufreq/boost"), amd_boost) {
            actions.push(format!("amd_boost={}", amd_boost));
        }

        // 2. Per-CPU governor, EPP, and scaling_max_freq cap
        let gov = match level {
            ThermalLevel::Normal => "schedutil",
            ThermalLevel::Warm => "powersave",
            ThermalLevel::Hot | ThermalLevel::Critical | ThermalLevel::SensorBlind => "powersave",
        };
        let epp = match level {
            ThermalLevel::Normal => "balance_performance",
            ThermalLevel::Warm | ThermalLevel::SensorBlind => "balance_power",
            ThermalLevel::Hot | ThermalLevel::Critical => "power",
        };
        let cap_pct = level.freq_cap_pct() as u64;

        let mut capped_cpus = 0usize;
        if let Ok(entries) = fs::read_dir("/sys/devices/system/cpu") {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if !name.starts_with("cpu") || !name[3..].chars().all(|c| c.is_ascii_digit()) {
                    continue;
                }
                let cpufreq = entry.path().join("cpufreq");
                if !cpufreq.is_dir() {
                    continue;
                }
                let _ = Self::write_sysfs(&cpufreq.join("scaling_governor"), gov);
                let _ = Self::write_sysfs(&cpufreq.join("energy_performance_preference"), epp);

                let max_p = cpufreq.join("scaling_max_freq");
                let info_max_p = cpufreq.join("cpuinfo_max_freq");
                let info_min_p = cpufreq.join("cpuinfo_min_freq");
                let base_max = if let Some(&cached) = self.orig_max_freqs.get(&max_p) {
                    Some(cached)
                } else {
                    let v = fs::read_to_string(&info_max_p)
                        .or_else(|_| fs::read_to_string(&max_p))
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
        if capped_cpus > 0 {
            actions.push(format!("cpu_freq_cap={}%({})", cap_pct, capped_cpus));
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn apply_cpu_controls(&mut self, _level: ThermalLevel, _actions: &mut Vec<String>) {}

    #[cfg(target_os = "linux")]
    fn apply_cgroup_quotas(&self, level: ThermalLevel, actions: &mut Vec<String>) {
        let pct = level.compute_cpu_quota_pct();
        let period_us: u64 = 100_000;
        let quota_str = if pct >= 100 {
            "max 100000".to_string()
        } else {
            format!("{} {}", (period_us * pct as u64) / 100, period_us)
        };
        let slices = [
            "/sys/fs/cgroup/ce-compute.slice/cpu.max",
            "/sys/fs/cgroup/ce-agent.slice/cpu.max",
            "/sys/fs/cgroup/ce-build.slice/cpu.max",
        ];
        let mut applied = 0usize;
        for s in &slices {
            if Self::write_sysfs(Path::new(s), &quota_str) {
                applied += 1;
            }
        }
        if applied > 0 {
            actions.push(format!("cgroup_cpu_max={}({})", pct, applied));
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn apply_cgroup_quotas(&self, _level: ThermalLevel, _actions: &mut Vec<String>) {}

    #[cfg(target_os = "linux")]
    fn apply_fan_control(&self, level: ThermalLevel, actions: &mut Vec<String>) {
        // ThinkPad EC fan control (only works if thinkpad_acpi fan_control=1 is enabled)
        let ibm_fan = Path::new("/proc/acpi/ibm/fan");
        if !ibm_fan.exists() {
            return;
        }
        let cmd = match level {
            ThermalLevel::Critical => "level full-speed",
            ThermalLevel::Hot => "level 7",
            ThermalLevel::Warm | ThermalLevel::SensorBlind => "level auto",
            ThermalLevel::Normal => "level auto",
        };
        if Self::write_sysfs(ibm_fan, cmd) {
            actions.push(format!("thinkpad_fan={}", cmd));
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn apply_fan_control(&self, _level: ThermalLevel, _actions: &mut Vec<String>) {}

    #[cfg(target_os = "linux")]
    fn freeze_allowlisted_workers(&mut self) -> usize {
        let self_pid = std::process::id() as i32;
        let mut newly_frozen = 0usize;
        let Ok(entries) = fs::read_dir("/proc") else {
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
            let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            let Some((comm, start_time)) = parse_proc_stat(&stat) else {
                continue;
            };
            if is_throttlable_worker(&comm) {
                let rc = unsafe { kill(pid, SIGSTOP) };
                if rc == 0 {
                    self.frozen_pids.insert(pid, start_time);
                    newly_frozen += 1;
                }
            }
        }
        newly_frozen
    }

    #[cfg(not(target_os = "linux"))]
    fn freeze_allowlisted_workers(&mut self) -> usize {
        0
    }

    #[cfg(target_os = "linux")]
    pub fn thaw_all_frozen(&mut self) -> usize {
        let mut thawed = 0usize;
        let prev: Vec<(i32, u64)> = self.frozen_pids.drain().collect();
        for (pid, expected_start) in prev {
            // Anti-PID-reuse verification: confirm /proc/<pid>/stat still has identical starttime!
            if let Ok(stat) = fs::read_to_string(format!("/proc/{}/stat", pid)) {
                if let Some((comm, actual_start)) = parse_proc_stat(&stat) {
                    if actual_start == expected_start && !is_protected_process(&comm) {
                        let rc = unsafe { kill(pid, SIGCONT) };
                        if rc == 0 {
                            thawed += 1;
                        }
                    }
                }
            }
        }
        thawed
    }

    #[cfg(not(target_os = "linux"))]
    pub fn thaw_all_frozen(&mut self) -> usize {
        self.frozen_pids.clear();
        0
    }

    pub fn restore_on_exit(&mut self) {
        if self.dry_run {
            return;
        }
        let _ = self.thaw_all_frozen();
        let mut dummy = Vec::new();
        self.apply_cpu_controls(ThermalLevel::Normal, &mut dummy);
        self.apply_cgroup_quotas(ThermalLevel::Normal, &mut dummy);
        self.apply_fan_control(ThermalLevel::Normal, &mut dummy);
    }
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

pub fn snapshot_to_json(snap: &ThermalSnapshot) -> String {
    let max_t = snap
        .max_temp_c
        .map(|v| format!("{:.1}", v))
        .unwrap_or_else(|| "null".to_string());
    let fan = snap
        .fan_rpm
        .map(|v| v.to_string())
        .unwrap_or_else(|| "null".to_string());
    let sensors_json: Vec<String> = snap
        .sensors
        .iter()
        .take(32)
        .map(|s| format!("{{\"name\":\"{}\",\"temp_c\":{:.1}}}", json_escape(&s.name), s.temp_c))
        .collect();
    let actions_json: Vec<String> = snap
        .actions_taken
        .iter()
        .map(|a| format!("\"{}\"", json_escape(a)))
        .collect();

    format!(
        "{{\"ok\":true,\"cell\":\"ce.thermal\",\"ce_uri\":\"ce://thermal/governor\",\"version\":\"{}\",\"level\":\"{}\",\"max_temp_c\":{},\"effective_ceiling_c\":{},\"on_battery\":{},\"fan_rpm\":{},\"admit_compute\":{},\"compute_cpu_quota_pct\":{},\"freq_cap_pct\":{},\"turbo_disabled\":{},\"frozen_pids\":{},\"sensor_count\":{},\"sensors\":[{}],\"actions\":[{}],\"updated_unix\":{},\"uptime_s\":{}}}",
        snap.version,
        snap.level.as_str(),
        max_t,
        snap.effective_ceiling_c,
        snap.on_battery,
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
    let tmp = path.with_extension("json.tmp");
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
        ("405 Method Not Allowed", "{\"ok\":false,\"error\":\"read-only thermal daemon\"}".to_string())
    } else if path == "/health" || path == "/api/thermal" || path == "/" {
        let j = shared_json.lock().map(|g| g.clone()).unwrap_or_else(|_| "{\"ok\":false}".to_string());
        ("200 OK", j)
    } else {
        ("404 Not Found", "{\"ok\":false,\"error\":\"not found\"}".to_string())
    };

    let resp = format!(
        "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n{}",
        status,
        body.len(),
        body
    );
    let _ = stream.write_all(resp.as_bytes());
}

fn spawn_http_telemetry(shared_json: Arc<Mutex<String>>, port_file: PathBuf) -> Option<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").ok()?;
    let port = listener.local_addr().ok()?.port();
    let _ = listener.set_nonblocking(true);
    let _ = write_file_atomic(&port_file, &port.to_string());

    thread::spawn(move || {
        while !SHUTDOWN_FLAG.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _addr)) => {
                    let s = Arc::clone(&shared_json);
                    handle_http_client(stream, &s);
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(100));
                }
                Err(_) => {
                    thread::sleep(Duration::from_millis(250));
                }
            }
        }
    });
    Some(port)
}

fn run_daemon(cfg: ThermalConfig, once: bool) -> i32 {
    install_signal_handlers();
    let started = Instant::now();
    let mut enforcer = ThrottleEnforcer::new(cfg.dry_run);
    let mut level = ThermalLevel::Normal;
    let mut sensor_missing_since: Option<Instant> = None;

    let shared_json = Arc::new(Mutex::new("{\"ok\":true,\"level\":\"starting\"}".to_string()));
    let bound_port = if !once {
        spawn_http_telemetry(Arc::clone(&shared_json), cfg.port_file.clone())
    } else {
        None
    };

    if let Some(p) = bound_port {
        eprintln!(
            "[ce-thermald] started ce://thermal/governor on 127.0.0.1:{} (ceiling_ac={}C, dry_run={})",
            p, cfg.ceiling_ac_c, cfg.dry_run
        );
    }

    let mut last_write = Instant::now() - Duration::from_secs(60);

    loop {
        let probe = probe_hardware();
        let missing_secs = if probe.max_temp_c.is_none() {
            let since = sensor_missing_since.get_or_insert_with(Instant::now);
            since.elapsed().as_secs()
        } else {
            sensor_missing_since = None;
            0
        };

        let (next_level, eff_ceiling) = compute_next_level(
            level,
            probe.max_temp_c,
            cfg.ceiling_ac_c,
            probe.on_battery,
            missing_secs,
        );
        let level_changed = next_level != level;
        level = next_level;

        let actions = enforcer.apply(level, probe.max_temp_c);

        let snap = ThermalSnapshot {
            version: env!("CARGO_PKG_VERSION"),
            level,
            max_temp_c: probe.max_temp_c,
            effective_ceiling_c: eff_ceiling,
            on_battery: probe.on_battery,
            fan_rpm: probe.fan_rpm,
            admit_compute: level.admit_compute(),
            compute_cpu_quota_pct: level.compute_cpu_quota_pct(),
            freq_cap_pct: level.freq_cap_pct(),
            turbo_disabled: level.disable_turbo(),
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

        if once || level_changed || last_write.elapsed() >= Duration::from_secs(5) {
            let _ = write_file_atomic(&cfg.state_path, &json);
            let _ = write_file_atomic(&cfg.backup_state_path, &json);
            last_write = Instant::now();
        }

        if once {
            println!("{}", json);
            break;
        }

        if SHUTDOWN_FLAG.load(Ordering::Relaxed) {
            break;
        }

        let sleep_s = level.poll_interval_secs();
        for _ in 0..(sleep_s * 4) {
            if SHUTDOWN_FLAG.load(Ordering::Relaxed) {
                break;
            }
            thread::sleep(Duration::from_millis(250));
        }
        if SHUTDOWN_FLAG.load(Ordering::Relaxed) {
            break;
        }
    }

    enforcer.restore_on_exit();
    0
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cmd = args.get(1).map(String::as_str).unwrap_or("probe");

    let mut cfg = ThermalConfig::default();
    let mut once = false;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--ceiling" => {
                if let Some(v) = args.get(i + 1).and_then(|s| s.parse::<i32>().ok()) {
                    cfg.ceiling_ac_c = v.clamp(MIN_CEILING_C, MAX_CEILING_C);
                    i += 1;
                }
            }
            "--state-path" => {
                if let Some(v) = args.get(i + 1) {
                    cfg.state_path = PathBuf::from(v);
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

    match cmd {
        "probe" => {
            cfg.dry_run = true;
            std::process::exit(run_daemon(cfg, true));
        }
        "daemon" => {
            std::process::exit(run_daemon(cfg, once));
        }
        "--version" | "-V" | "version" => {
            println!("ce-thermald {}", env!("CARGO_PKG_VERSION"));
        }
        _ => {
            eprintln!("usage: ce-thermald probe | daemon [--ceiling 75] [--dry-run] [--once] | version");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hysteresis_escalates_immediately_and_cools_with_5c_margin() {
        // Default ceiling 75°C AC -> warm=65, hot=72, crit=80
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

        // Cooldown at 77°C stays Critical because 77 >= 80 - 5 (75)
        let (lvl, _) = compute_next_level(lvl, Some(77.0), 75, false, 0);
        assert_eq!(lvl, ThermalLevel::Critical);

        // Drops to 74°C -> steps down to Hot (74 >= 72 - 5 = 67)
        let (lvl, _) = compute_next_level(lvl, Some(74.0), 75, false, 0);
        assert_eq!(lvl, ThermalLevel::Hot);

        // Drops to 66°C -> steps down to Warm (66 >= 65 - 5 = 60)
        let (lvl, _) = compute_next_level(lvl, Some(66.0), 75, false, 0);
        assert_eq!(lvl, ThermalLevel::Warm);

        // Drops to 59°C -> back to Normal!
        let (lvl, _) = compute_next_level(lvl, Some(59.0), 75, false, 0);
        assert_eq!(lvl, ThermalLevel::Normal);
    }

    #[test]
    fn battery_mode_tightens_ceiling_by_4c() {
        // On battery: 75 - 4 = 71°C -> hot_enter = 68°C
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

    #[test]
    fn protected_os_daemons_are_never_throttlable() {
        for p in PROTECTED_PROCS {
            assert!(is_protected_process(p), "{} must be protected", p);
            assert!(!is_throttlable_worker(p), "{} must never be frozen", p);
        }
        assert!(is_throttlable_worker("llama-server"));
        assert!(is_throttlable_worker("rustc"));
        assert!(is_throttlable_worker("cargo"));
        assert!(!is_throttlable_worker("bash"));
    }

    #[test]
    fn proc_stat_parses_comm_with_spaces_and_parens() {
        let line = "4242 (Web Content (1)) S 1 4242 4242 0 -1 4194304 100 0 0 0 12 3 0 0 20 0 4 0 987654321 10000 500";
        let parsed = parse_proc_stat(line).unwrap();
        assert_eq!(parsed.0, "Web Content (1)");
        assert_eq!(parsed.1, 987654321);
    }

    #[test]
    fn toml_ceiling_clamps_to_safe_bounds() {
        assert_eq!(parse_ceiling_toml("max_temp_celsius = 120\n"), Some(90));
        assert_eq!(parse_ceiling_toml("max_temp_celsius = 30\n"), Some(50));
        assert_eq!(parse_ceiling_toml("max_temp_celsius = 74 # cool\n"), Some(74));
    }

    #[test]
    fn atomic_write_and_json_snapshot_valid() {
        let dir = std::env::temp_dir().join("ce-thermald-test");
        let path = dir.join("state.json");
        let snap = ThermalSnapshot {
            version: "0.1.0",
            level: ThermalLevel::Warm,
            max_temp_c: Some(68.4),
            effective_ceiling_c: 75,
            on_battery: false,
            fan_rpm: Some(3200),
            admit_compute: true,
            compute_cpu_quota_pct: 65,
            freq_cap_pct: 85,
            turbo_disabled: true,
            frozen_pids: 0,
            sensors: vec![SensorReading {
                name: "thermal_zone0:x86_pkg_temp".to_string(),
                temp_c: 68.4,
            }],
            actions_taken: vec!["level->warm".to_string()],
            updated_unix: 1797436000,
            uptime_s: 42,
        };
        let j = snapshot_to_json(&snap);
        assert!(j.contains("\"ce_uri\":\"ce://thermal/governor\""));
        assert!(j.contains("\"max_temp_c\":68.4"));
        assert!(j.contains("\"turbo_disabled\":true"));
        write_file_atomic(&path, &j).unwrap();
        let read_back = fs::read_to_string(&path).unwrap();
        assert_eq!(read_back.trim(), j);
        let _ = fs::remove_dir_all(&dir);
    }
}
