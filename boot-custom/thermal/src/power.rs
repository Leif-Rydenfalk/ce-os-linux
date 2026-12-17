//! [neon] Battery-Safe Compute-Pause (`BatteryConserve`), 40-80% Charge-Band Longevity,
//! Live Wattage Governor, and Optional NVIDIA/AMD GPU Telemetry & Power-Limit Control
//! for `ce-thermald` (`ce://thermal/governor`).
//!
//! Safety invariants:
//! - NEVER calls or triggers host power-off/shutdown/halt on AC loss or battery discharge.
//! - Ignores peripheral device batteries (`power_supply/*/scope == "Device"`, e.g. wireless
//!   mice/keyboards/headsets `hidpp_battery_*`) so peripherals NEVER trigger `BatteryConserve`.
//! - On AC loss or system battery discharging, enters `BatteryConserve` immediately:
//!   `admit_compute = false`, CPU governor -> `powersave`, turbo disabled, governed batch
//!   compute/LLM workers paused (`SIGSTOP` via pidfd + starttime verification), desktop/UI/comms
//!   kept 100% alive.
//! - Resumes (`SIGCONT` + `admit_compute = true`) only after configurable AC-stable hysteresis
//!   (default 15,000 ms) so grid flicker (e.g. Nairobi power flicker) never thrashes workloads.
//! - Enforces safe 40%-80% battery longevity charge band via Linux sysfs
//!   `charge_control_{start,end}_threshold` where supported, with `start < end` write ordering.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub const DEFAULT_AC_STABLE_HYSTERESIS_SECS: u64 = 15;
pub const MIN_AC_STABLE_HYSTERESIS_SECS: u64 = 1;
pub const MAX_AC_STABLE_HYSTERESIS_SECS: u64 = 600;

pub const DEFAULT_CHARGE_START_PCT: u8 = 40;
pub const DEFAULT_CHARGE_END_PCT: u8 = 80;
pub const MIN_CHARGE_START_PCT: u8 = 10;
pub const MAX_CHARGE_START_PCT: u8 = 90;
pub const MIN_CHARGE_END_PCT: u8 = 20;
pub const MAX_CHARGE_END_PCT: u8 = 100;
pub const MIN_CHARGE_GAP_PCT: u8 = 5;

pub const MIN_POWER_BUDGET_WATTS: f64 = 5.0;
const POWER_BUDGET_NONE_HOLD_TICKS: u32 = 3;
const NVIDIA_SMI_TIMEOUT_MS: u64 = 1500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChargeBandConfig {
    pub start_pct: u8,
    pub end_pct: u8,
}

impl Default for ChargeBandConfig {
    fn default() -> Self {
        Self {
            start_pct: DEFAULT_CHARGE_START_PCT,
            end_pct: DEFAULT_CHARGE_END_PCT,
        }
    }
}

impl ChargeBandConfig {
    /// Clamps charge band to safe longevity bounds while preserving `start + 5 <= end`.
    pub fn new(start: u8, end: u8) -> Self {
        let mut s = start.clamp(MIN_CHARGE_START_PCT, MAX_CHARGE_START_PCT);
        let mut e = end.clamp(MIN_CHARGE_END_PCT, MAX_CHARGE_END_PCT);
        if s.saturating_add(MIN_CHARGE_GAP_PCT) > e {
            if e >= MIN_CHARGE_START_PCT + MIN_CHARGE_GAP_PCT {
                s = e - MIN_CHARGE_GAP_PCT;
            } else {
                s = MIN_CHARGE_START_PCT;
                e = MIN_CHARGE_START_PCT + MIN_CHARGE_GAP_PCT;
            }
        }
        Self {
            start_pct: s,
            end_pct: e,
        }
    }

    pub fn parse_band(spec: &str) -> Option<Self> {
        let (a, b) = spec.trim().split_once('-')?;
        let s = a.trim().parse::<u8>().ok()?;
        let e = b.trim().parse::<u8>().ok()?;
        Some(Self::new(s, e))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChargeBandStatus {
    pub target_start_pct: u8,
    pub target_end_pct: u8,
    pub actual_start_pct: Option<u8>,
    pub actual_end_pct: Option<u8>,
    pub supported: bool,
    pub enforced: bool,
    pub batteries: Vec<String>,
}

impl ChargeBandStatus {
    pub fn unsupported(cfg: ChargeBandConfig) -> Self {
        Self {
            target_start_pct: cfg.start_pct,
            target_end_pct: cfg.end_pct,
            actual_start_pct: None,
            actual_end_pct: None,
            supported: false,
            enforced: false,
            batteries: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NvidiaGpuReading {
    pub index: u32,
    pub temp_c: f64,
    pub power_draw_w: Option<f64>,
    pub power_limit_w: Option<f64>,
    pub min_limit_w: Option<f64>,
    pub default_limit_w: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct PowerProbe {
    pub ac_online: bool,
    pub battery_discharging: bool,
    pub on_battery: bool,
    pub battery_pct: Option<u8>,
    pub watts_now: Option<f64>,
    pub charge_band: ChargeBandStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatteryTransition {
    Inactive,
    Entered,
    Active,
    WaitingAcStable { stable_secs: u64, required_secs: u64 },
    Exited,
}

/// Pure, deterministic state machine for Battery-Safe Compute-Pause (`BatteryConserve`).
///
/// Immediately pauses compute on AC loss or system battery discharging, and requires continuous
/// stable AC (not discharging) for `hysteresis_secs * 1000` milliseconds (default 15,000 ms)
/// so floor quantization never exits early and power flicker never thrashes workloads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatteryConserveGovernor {
    pub active: bool,
    pub hysteresis_secs: u64,
    ac_stable_since_ms: Option<u64>,
    pub ac_stable_secs: u64,
}

impl BatteryConserveGovernor {
    pub fn new(hysteresis_secs: u64) -> Self {
        Self {
            active: false,
            hysteresis_secs: hysteresis_secs
                .clamp(MIN_AC_STABLE_HYSTERESIS_SECS, MAX_AC_STABLE_HYSTERESIS_SECS),
            ac_stable_since_ms: None,
            ac_stable_secs: 0,
        }
    }

    pub fn update_ms(
        &mut self,
        ac_online: bool,
        battery_discharging: bool,
        now_mono_ms: u64,
    ) -> BatteryTransition {
        let on_battery_or_draining = !ac_online || battery_discharging;
        if on_battery_or_draining {
            let entered = !self.active;
            self.active = true;
            self.ac_stable_since_ms = None;
            self.ac_stable_secs = 0;
            return if entered {
                BatteryTransition::Entered
            } else {
                BatteryTransition::Active
            };
        }

        if !self.active {
            self.ac_stable_since_ms = None;
            self.ac_stable_secs = 0;
            return BatteryTransition::Inactive;
        }

        let since_ms = *self.ac_stable_since_ms.get_or_insert(now_mono_ms);
        let stable_ms = now_mono_ms.saturating_sub(since_ms);
        let required_ms = self.hysteresis_secs.saturating_mul(1000);
        self.ac_stable_secs = stable_ms / 1000;
        if stable_ms >= required_ms {
            self.active = false;
            self.ac_stable_since_ms = None;
            BatteryTransition::Exited
        } else {
            BatteryTransition::WaitingAcStable {
                stable_secs: self.ac_stable_secs,
                required_secs: self.hysteresis_secs,
            }
        }
    }
}

/// Pure, deterministic site wattage budget governor with 10% cooldown hysteresis and
/// transient `None` hold so a single missed sensor read never wipes throttle hysteresis.
#[derive(Clone, Debug)]
pub struct PowerBudgetGovernor {
    pub budget_watts: Option<f64>,
    pub exceeded: bool,
    pub severe: bool,
    missing_ticks: u32,
}

impl PowerBudgetGovernor {
    pub fn new(budget_watts: Option<f64>) -> Self {
        let sanitized = budget_watts.filter(|w| w.is_finite() && *w >= MIN_POWER_BUDGET_WATTS);
        Self {
            budget_watts: sanitized,
            exceeded: false,
            severe: false,
            missing_ticks: 0,
        }
    }

    pub fn update(&mut self, watts_now: Option<f64>) {
        let Some(cap) = self.budget_watts else {
            self.exceeded = false;
            self.severe = false;
            self.missing_ticks = 0;
            return;
        };
        let Some(w) = watts_now.filter(|v| v.is_finite() && *v >= 0.0) else {
            self.missing_ticks = self.missing_ticks.saturating_add(1);
            if self.missing_ticks > POWER_BUDGET_NONE_HOLD_TICKS {
                self.exceeded = false;
                self.severe = false;
            }
            return;
        };
        self.missing_ticks = 0;

        let clear_threshold = cap * 0.90;
        let severe_threshold = cap * 1.15;

        if w > cap {
            self.exceeded = true;
        } else if w <= clear_threshold {
            self.exceeded = false;
        }

        if w > severe_threshold {
            self.severe = true;
        } else if w <= cap {
            self.severe = false;
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PowerTomlSettings {
    pub ac_stable_hysteresis_secs: Option<u64>,
    pub charge_start_pct: Option<u8>,
    pub charge_end_pct: Option<u8>,
    pub power_budget_watts: Option<f64>,
    pub vm_policy: Option<String>,
}

pub fn load_power_settings_from_network_toml() -> PowerTomlSettings {
    fs::read_to_string("/etc/ce-os/network.toml")
        .map(|s| parse_power_toml(&s))
        .unwrap_or_default()
}

pub fn parse_power_toml(text: &str) -> PowerTomlSettings {
    let mut out = PowerTomlSettings::default();
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim().trim_matches('"');
        match key {
            "ac_stable_hysteresis_secs" => {
                if let Ok(n) = val.parse::<u64>() {
                    out.ac_stable_hysteresis_secs = Some(
                        n.clamp(MIN_AC_STABLE_HYSTERESIS_SECS, MAX_AC_STABLE_HYSTERESIS_SECS),
                    );
                }
            }
            "charge_start_pct" => {
                if let Ok(n) = val.parse::<u8>() {
                    out.charge_start_pct =
                        Some(n.clamp(MIN_CHARGE_START_PCT, MAX_CHARGE_START_PCT));
                }
            }
            "charge_end_pct" => {
                if let Ok(n) = val.parse::<u8>() {
                    out.charge_end_pct = Some(n.clamp(MIN_CHARGE_END_PCT, MAX_CHARGE_END_PCT));
                }
            }
            "power_budget_watts" => {
                if let Ok(w) = val.parse::<f64>() {
                    if w.is_finite() && w >= MIN_POWER_BUDGET_WATTS {
                        out.power_budget_watts = Some(w);
                    }
                }
            }
            "vm_policy" => {
                if !val.is_empty() {
                    out.vm_policy = Some(val.to_ascii_lowercase());
                }
            }
            _ => {}
        }
    }
    out
}

#[derive(Clone, Copy, Debug)]
struct RaplSample {
    energy_uj: u64,
    max_range_uj: u64,
    at_secs: f64,
}

/// Tracks Intel/AMD RAPL cumulative energy counters (`<sysfs>/class/powercap/intel-rapl:<N>`).
#[derive(Clone, Debug, Default)]
pub struct RaplTracker {
    prev: HashMap<PathBuf, RaplSample>,
}

impl RaplTracker {
    pub fn new() -> Self {
        Self {
            prev: HashMap::new(),
        }
    }

    pub fn sample_watts(&mut self, sysfs_root: &Path, now_secs: f64) -> Option<f64> {
        let powercap = sysfs_root.join("class/powercap");
        let entries = fs::read_dir(&powercap).ok()?;
        let mut total_watts = 0.0f64;
        let mut got_delta = false;

        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            // Sum only top-level package domains (`intel-rapl:0`, `intel-rapl:1`),
            // never sub-domains (`intel-rapl:0:0`) which would double-count.
            if !name.starts_with("intel-rapl:") {
                continue;
            }
            let suffix = &name["intel-rapl:".len()..];
            if suffix.is_empty() || !suffix.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let dir = entry.path();
            let Ok(raw_energy) = fs::read_to_string(dir.join("energy_uj")) else {
                continue;
            };
            let Ok(energy_uj) = raw_energy.trim().parse::<u64>() else {
                continue;
            };
            let max_range_uj = fs::read_to_string(dir.join("max_energy_range_uj"))
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(0);

            if let Some(prev) = self.prev.get(&dir) {
                let dt = now_secs - prev.at_secs;
                if dt >= 0.05 && dt.is_finite() {
                    let delta_opt = if energy_uj >= prev.energy_uj {
                        Some(energy_uj - prev.energy_uj)
                    } else if prev.max_range_uj > prev.energy_uj {
                        Some((prev.max_range_uj - prev.energy_uj).saturating_add(energy_uj))
                    } else {
                        // Missing/zero max_energy_range_uj on counter wrap: skip invalid sample
                        // instead of emitting a bogus 0.0W reading!
                        None
                    };
                    if let Some(delta_uj) = delta_opt {
                        let watts = (delta_uj as f64) / (dt * 1_000_000.0);
                        if watts.is_finite() && (0.0..=2000.0).contains(&watts) {
                            total_watts += watts;
                            got_delta = true;
                        }
                    }
                }
            }
            self.prev.insert(
                dir,
                RaplSample {
                    energy_uj,
                    max_range_uj,
                    at_secs: now_secs,
                },
            );
        }

        if got_delta {
            Some(round_2(total_watts))
        } else {
            None
        }
    }
}

fn round_2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn is_ac_supply_type(ptype: &str) -> bool {
    let t = ptype.trim();
    t.eq_ignore_ascii_case("Mains")
        || t.eq_ignore_ascii_case("USB")
        || t.eq_ignore_ascii_case("USB_PD")
        || t.eq_ignore_ascii_case("USB_PD_DRP")
        || t.eq_ignore_ascii_case("USB_C")
        || t.eq_ignore_ascii_case("USB_DCP")
        || t.eq_ignore_ascii_case("USB_CDP")
        || t.eq_ignore_ascii_case("USB_ACA")
}

/// Returns true when a Linux `/sys/class/power_supply/*` entry belongs to a peripheral
/// device (wireless mouse/keyboard/headset/gamepad, `scope == "Device"`), NOT system power.
pub fn is_peripheral_device_supply(dir: &Path) -> bool {
    if let Ok(scope) = fs::read_to_string(dir.join("scope")) {
        if scope.trim().eq_ignore_ascii_case("Device") {
            return true;
        }
    }
    false
}

/// Returns true if a USB-C port is currently sourcing power OUT to an external peripheral
/// rather than sinking AC power into the laptop.
fn is_usb_sourcing_power(dir: &Path) -> bool {
    if let Ok(role) = fs::read_to_string(dir.join("power_role")) {
        let r = role.trim().to_ascii_lowercase();
        if r == "source" || r.contains("[source]") {
            return true;
        }
    }
    false
}

fn read_u64_file(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse::<u64>().ok()
}

fn read_i64_file(path: &Path) -> Option<i64> {
    fs::read_to_string(path).ok()?.trim().parse::<i64>().ok()
}

fn read_u8_file(path: &Path) -> Option<u8> {
    fs::read_to_string(path).ok()?.trim().parse::<u8>().ok()
}

fn read_supply_watts(dir: &Path) -> Option<f64> {
    if let Some(uw) = read_i64_file(&dir.join("power_now")) {
        let w = (uw.unsigned_abs() as f64) / 1_000_000.0;
        if w.is_finite() && w <= 2000.0 {
            return Some(w);
        }
    }
    if let (Some(ua), Some(uv)) = (
        read_i64_file(&dir.join("current_now")),
        read_i64_file(&dir.join("voltage_now")),
    ) {
        let w = ((ua.unsigned_abs() as f64) * (uv.unsigned_abs() as f64)) / 1_000_000_000_000.0;
        if w.is_finite() && w <= 2000.0 {
            return Some(w);
        }
    }
    None
}

fn read_battery_capacity_and_weight(dir: &Path) -> Option<(f64, f64)> {
    let weight = read_u64_file(&dir.join("energy_full"))
        .or_else(|| read_u64_file(&dir.join("charge_full")))
        .filter(|&w| w > 0)
        .map(|w| w as f64)
        .unwrap_or(1.0);

    if let Some(cap) = read_u8_file(&dir.join("capacity")) {
        return Some((cap.min(100) as f64, weight));
    }
    if let (Some(now), Some(full)) = (
        read_u64_file(&dir.join("energy_now")),
        read_u64_file(&dir.join("energy_full")),
    ) {
        if full > 0 {
            let pct = ((now as f64) * 100.0 / (full as f64)).clamp(0.0, 100.0);
            return Some((pct, full as f64));
        }
    }
    if let (Some(now), Some(full)) = (
        read_u64_file(&dir.join("charge_now")),
        read_u64_file(&dir.join("charge_full")),
    ) {
        if full > 0 {
            let pct = ((now as f64) * 100.0 / (full as f64)).clamp(0.0, 100.0);
            return Some((pct, full as f64));
        }
    }
    None
}

fn is_power_supply_hwmon_mirror(dir: &Path, chip_lower: &str) -> bool {
    if chip_lower.starts_with("bat")
        || chip_lower.starts_with("ac")
        || chip_lower.starts_with("ucsi_source_psy")
        || chip_lower.starts_with("hidpp")
    {
        return true;
    }
    if let Ok(dev_type) = fs::read_to_string(dir.join("device/type")) {
        let t = dev_type.trim();
        if t.eq_ignore_ascii_case("Battery") || is_ac_supply_type(t) {
            return true;
        }
    }
    false
}

/// Distinguishes discrete AMD GPUs from Ryzen APUs whose `amdgpu` power1_average reports the
/// entire APU package (already included in RAPL `intel-rapl:0`).
fn is_discrete_amdgpu(dir: &Path) -> bool {
    // Explicit discrete marker: dedicated VRAM >= 2 GiB with high power cap (>= 65W)
    // or explicit non-boot/secondary GPU (`device/boot_vga == 0`).
    if let Ok(bv) = fs::read_to_string(dir.join("device/boot_vga")) {
        if bv.trim() == "0" {
            return true;
        }
    }
    if let Some(cap_max_uw) = read_u64_file(&dir.join("power1_cap_max")) {
        if cap_max_uw >= 65_000_000 {
            return true;
        }
    }
    false
}

struct HwmonPowerSummary {
    total_w: Option<f64>,
    discrete_gpu_w: f64,
    apu_gpu_w: f64,
}

fn read_hwmon_power_watts(sysfs_root: &Path) -> HwmonPowerSummary {
    let hwmon_dir = sysfs_root.join("class/hwmon");
    let Ok(entries) = fs::read_dir(&hwmon_dir) else {
        return HwmonPowerSummary {
            total_w: None,
            discrete_gpu_w: 0.0,
            apu_gpu_w: 0.0,
        };
    };
    let mut total_w = 0.0f64;
    let mut discrete_gpu_w = 0.0f64;
    let mut apu_gpu_w = 0.0f64;
    let mut saw_any = false;

    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();

    for dir in dirs {
        let chip = fs::read_to_string(dir.join("name"))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if is_power_supply_hwmon_mirror(&dir, &chip) {
            continue;
        }
        let is_igpu = chip.contains("i915") || chip.contains("xe");
        let is_amdgpu = chip.contains("amdgpu");
        let is_nouveau = chip.contains("nouveau");
        let is_discrete = is_nouveau || (is_amdgpu && is_discrete_amdgpu(&dir));
        let is_apu = is_igpu || (is_amdgpu && !is_discrete);

        let Ok(files) = fs::read_dir(&dir) else {
            continue;
        };
        let mut by_channel: HashMap<String, (Option<f64>, Option<f64>)> = HashMap::new();
        for f in files.flatten() {
            let fname = f.file_name().to_string_lossy().to_string();
            if !fname.starts_with("power") {
                continue;
            }
            if let Some(stem) = fname.strip_suffix("_average") {
                if let Some(uw) = read_u64_file(&f.path()) {
                    let w = (uw as f64) / 1_000_000.0;
                    if w.is_finite() && w <= 2000.0 {
                        by_channel.entry(stem.to_string()).or_default().0 = Some(w);
                    }
                }
            } else if let Some(stem) = fname.strip_suffix("_input") {
                if let Some(uw) = read_u64_file(&f.path()) {
                    let w = (uw as f64) / 1_000_000.0;
                    if w.is_finite() && w <= 2000.0 {
                        by_channel.entry(stem.to_string()).or_default().1 = Some(w);
                    }
                }
            }
        }
        for (_stem, (avg, inp)) in by_channel {
            if let Some(w) = avg.or(inp) {
                total_w += w;
                if is_discrete {
                    discrete_gpu_w += w;
                } else if is_apu {
                    apu_gpu_w = apu_gpu_w.max(w);
                }
                saw_any = true;
            }
        }
    }

    HwmonPowerSummary {
        total_w: if saw_any { Some(round_2(total_w)) } else { None },
        discrete_gpu_w: round_2(discrete_gpu_w),
        apu_gpu_w: round_2(apu_gpu_w),
    }
}

fn sorted_power_supply_dirs(sysfs_root: &Path) -> Vec<(String, PathBuf)> {
    let ps_dir = sysfs_root.join("class/power_supply");
    let Ok(entries) = fs::read_dir(&ps_dir) else {
        return Vec::new();
    };
    let mut out: Vec<(String, PathBuf)> = entries
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().to_string(), e.path()))
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Probes AC online status, system battery discharging & percentage, live system wattage, and
/// current battery charge-band thresholds from an injectable Linux sysfs root.
///
/// `nvidia_watts`: optional sum of discrete NVIDIA GPU `power.draw` from bounded `nvidia-smi`.
pub fn probe_power_from_sysfs(
    sysfs_root: &Path,
    charge_cfg: ChargeBandConfig,
    rapl: &mut RaplTracker,
    now_secs: f64,
    nvidia_watts: f64,
) -> PowerProbe {
    let mut saw_ac = false;
    let mut any_ac_online = false;
    let mut saw_battery = false;
    let mut battery_discharging = false;

    let mut weighted_cap_sum = 0.0f64;
    let mut weight_sum = 0.0f64;

    let mut battery_watts: Option<f64> = None;
    let mut ac_watts: Option<f64> = None;

    let mut cb_supported = false;
    let mut cb_enforced = true;
    let mut cb_actual_start: Option<u8> = None;
    let mut cb_actual_end: Option<u8> = None;
    let mut cb_batteries: Vec<String> = Vec::new();

    for (name, dir) in sorted_power_supply_dirs(sysfs_root) {
        // NEVER let peripheral device batteries (wireless mice/keyboards/headsets) affect host power!
        if is_peripheral_device_supply(&dir) {
            continue;
        }
        let ptype = fs::read_to_string(dir.join("type")).unwrap_or_default();
        if is_ac_supply_type(&ptype) {
            if is_usb_sourcing_power(&dir) {
                continue;
            }
            saw_ac = true;
            if let Ok(v) = fs::read_to_string(dir.join("online")) {
                if v.trim() == "1" {
                    any_ac_online = true;
                    if let Some(w) = read_supply_watts(&dir) {
                        ac_watts = Some(ac_watts.unwrap_or(0.0) + w);
                    }
                }
            }
        } else if ptype.trim().eq_ignore_ascii_case("Battery") {
            saw_battery = true;
            if let Ok(st) = fs::read_to_string(dir.join("status")) {
                if st.trim().eq_ignore_ascii_case("Discharging") {
                    battery_discharging = true;
                }
            }
            if let Some((cap, weight)) = read_battery_capacity_and_weight(&dir) {
                weighted_cap_sum += cap * weight;
                weight_sum += weight;
            }
            if let Some(w) = read_supply_watts(&dir) {
                battery_watts = Some(battery_watts.unwrap_or(0.0) + w);
            }

            let start_p = dir.join("charge_control_start_threshold");
            let end_p = dir.join("charge_control_end_threshold");
            let has_start = start_p.exists();
            let has_end = end_p.exists();
            if has_start || has_end {
                cb_supported = true;
                cb_batteries.push(name);
                let cur_s = if has_start { read_u8_file(&start_p) } else { None };
                let cur_e = if has_end { read_u8_file(&end_p) } else { None };
                if cb_actual_start.is_none() {
                    cb_actual_start = cur_s;
                }
                if cb_actual_end.is_none() {
                    cb_actual_end = cur_e;
                }
                if has_start && cur_s != Some(charge_cfg.start_pct) {
                    cb_enforced = false;
                }
                if has_end && cur_e != Some(charge_cfg.end_pct) {
                    cb_enforced = false;
                }
            }
        }
    }

    let ac_online = if saw_ac {
        any_ac_online
    } else if saw_battery {
        !battery_discharging
    } else {
        // Desktop / cloud VM without ACPI power_supply: assume mains powered.
        true
    };
    let on_battery = !ac_online || battery_discharging;

    let battery_pct = if weight_sum > 0.0 {
        Some((weighted_cap_sum / weight_sum).round().clamp(0.0, 100.0) as u8)
    } else {
        None
    };

    let rapl_watts = rapl.sample_watts(sysfs_root, now_secs);
    let hwmon = read_hwmon_power_watts(sysfs_root);
    let nv_w = if nvidia_watts.is_finite() && nvidia_watts > 0.05 {
        nvidia_watts
    } else {
        0.0
    };

    let watts_now = if battery_discharging && battery_watts.map_or(false, |w| w > 0.05) {
        // Direct total system discharge draw from system battery fuel gauge
        battery_watts.map(round_2)
    } else if ac_watts.map_or(false, |w| w > 0.05) {
        // Direct AC/USB-PD adapter power draw
        ac_watts.map(round_2)
    } else if let Some(rw) = rapl_watts.filter(|&w| w > 0.05) {
        // Avoid APU/iGPU double-counting: take max(RAPL, APU) + discrete GPU only!
        Some(round_2(rw.max(hwmon.apu_gpu_w) + hwmon.discrete_gpu_w + nv_w))
    } else if let Some(hw) = hwmon.total_w.filter(|&w| w > 0.05) {
        Some(round_2(hw + nv_w))
    } else if nv_w > 0.05 {
        Some(round_2(nv_w))
    } else if let Some(bw) = battery_watts {
        Some(round_2(bw))
    } else if let Some(rw) = rapl_watts {
        Some(round_2(rw))
    } else {
        hwmon.total_w.map(round_2)
    };

    let charge_band = ChargeBandStatus {
        target_start_pct: charge_cfg.start_pct,
        target_end_pct: charge_cfg.end_pct,
        actual_start_pct: cb_actual_start,
        actual_end_pct: cb_actual_end,
        supported: cb_supported,
        enforced: cb_supported && cb_enforced,
        batteries: cb_batteries,
    };

    PowerProbe {
        ac_online,
        battery_discharging,
        on_battery,
        battery_pct,
        watts_now,
        charge_band,
    }
}

/// Parses CSV output of:
/// `nvidia-smi --query-gpu=index,temperature.gpu,power.draw,power.limit,power.min_limit,power.default_limit --format=csv,noheader,nounits`
pub fn parse_nvidia_smi_csv(csv: &str) -> Vec<NvidiaGpuReading> {
    let parse_opt_f64 = |s: &str| -> Option<f64> {
        let t = s.trim();
        if t.is_empty() || t.starts_with('[') || t.eq_ignore_ascii_case("N/A") {
            return None;
        }
        t.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0)
    };

    let mut out = Vec::new();
    for line in csv.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cols: Vec<&str> = trimmed.split(',').collect();
        if cols.len() < 2 {
            continue;
        }
        let Ok(index) = cols[0].trim().parse::<u32>() else {
            continue;
        };
        let Some(temp_c) = parse_opt_f64(cols[1]) else {
            continue;
        };
        if !(5.0..=125.0).contains(&temp_c) {
            continue;
        }
        let power_draw_w = cols.get(2).and_then(|s| parse_opt_f64(s));
        let power_limit_w = cols.get(3).and_then(|s| parse_opt_f64(s));
        let min_limit_w = cols.get(4).and_then(|s| parse_opt_f64(s));
        let default_limit_w = cols.get(5).and_then(|s| parse_opt_f64(s));
        out.push(NvidiaGpuReading {
            index,
            temp_c,
            power_draw_w,
            power_limit_w,
            min_limit_w,
            default_limit_w,
        });
    }
    out
}

/// Runs a bounded-timeout command without hanging the daemon.
pub fn run_command_bounded(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let out = child.wait_with_output().ok()?;
                return Some(String::from_utf8_lossy(&out.stdout).into_owned());
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                // cell-check: allow tight-timer (bounded subprocess exit wait)
                thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Probes proprietary NVIDIA GPUs via bounded `nvidia-smi` ONLY when `/dev/nvidiactl` exists.
pub fn probe_nvidia_gpus() -> Vec<NvidiaGpuReading> {
    if !Path::new("/dev/nvidiactl").exists() {
        return Vec::new();
    }
    let Some(stdout) = run_command_bounded(
        "nvidia-smi",
        &[
            "--query-gpu=index,temperature.gpu,power.draw,power.limit,power.min_limit,power.default_limit",
            "--format=csv,noheader,nounits",
        ],
        Duration::from_millis(NVIDIA_SMI_TIMEOUT_MS),
    ) else {
        return Vec::new();
    };
    parse_nvidia_smi_csv(&stdout)
}

/// Applies or restores bounded NVIDIA GPU power limits (`nvidia-smi -i <idx> -pl <watts>`).
pub fn apply_nvidia_power_limits(
    gpus: &[NvidiaGpuReading],
    cap_pct: u32,
    restore: bool,
    dry_run: bool,
) -> Vec<String> {
    if dry_run || gpus.is_empty() || !Path::new("/dev/nvidiactl").exists() {
        return Vec::new();
    }
    let mut actions = Vec::new();
    for g in gpus {
        let Some(def_w) = g.default_limit_w.filter(|&w| w >= 15.0) else {
            continue;
        };
        let min_w = g.min_limit_w.unwrap_or(def_w * 0.5).max(15.0).min(def_w);
        let target_w = if restore || cap_pct >= 100 {
            def_w
        } else {
            ((def_w * (cap_pct as f64)) / 100.0).clamp(min_w, def_w)
        };
        if let Some(cur_w) = g.power_limit_w {
            if (cur_w - target_w).abs() < 2.0 {
                continue;
            }
        }
        let idx_s = g.index.to_string();
        let pl_s = format!("{:.0}", target_w.round());
        if run_command_bounded(
            "nvidia-smi",
            &["-i", &idx_s, "-pl", &pl_s],
            Duration::from_millis(NVIDIA_SMI_TIMEOUT_MS),
        )
        .is_some()
        {
            actions.push(format!("nvidia_gpu{}_pl={}W", g.index, pl_s));
        }
    }
    actions
}

/// Applies or restores AMD GPU `hwmon/*/power1_cap` (microwatts) under an injectable sysfs root.
pub fn apply_amd_gpu_power_caps(
    sysfs_root: &Path,
    cap_pct: u32,
    restore: bool,
    dry_run: bool,
    orig_caps: &mut HashMap<PathBuf, u64>,
) -> Vec<String> {
    if dry_run {
        return Vec::new();
    }
    let hwmon_dir = sysfs_root.join("class/hwmon");
    let Ok(entries) = fs::read_dir(&hwmon_dir) else {
        return Vec::new();
    };
    let mut actions = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        let chip = fs::read_to_string(dir.join("name"))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if !chip.contains("amdgpu") {
            continue;
        }
        let cap_p = dir.join("power1_cap");
        if !cap_p.exists() {
            continue;
        }
        let base_uw = if let Some(&saved) = orig_caps.get(&cap_p) {
            saved
        } else if let Some(cur) = read_u64_file(&cap_p)
            .or_else(|| read_u64_file(&dir.join("power1_cap_default")))
        {
            orig_caps.insert(cap_p.clone(), cur);
            cur
        } else {
            continue;
        };
        let min_uw = read_u64_file(&dir.join("power1_cap_min"))
            .unwrap_or(base_uw / 2)
            .min(base_uw);
        let target_uw = if restore || cap_pct >= 100 {
            base_uw
        } else {
            ((base_uw * (cap_pct as u64)) / 100).clamp(min_uw, base_uw)
        };
        if write_sysfs_value(&cap_p, &target_uw.to_string()) {
            actions.push(format!("amdgpu_power1_cap={}W", target_uw / 1_000_000));
        }
    }
    actions
}

fn write_sysfs_value(path: &Path, val: &str) -> bool {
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

/// Computes safe write order (`StartFirst` vs `EndFirst`) so kernel drivers enforcing
/// `start < end` on every individual sysfs write never reject the transition with `EINVAL`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThresholdWriteOrder {
    StartFirst,
    EndFirst,
}

pub fn choose_threshold_write_order(
    cur_start: Option<u8>,
    cur_end: Option<u8>,
    target: ChargeBandConfig,
) -> ThresholdWriteOrder {
    if let Some(ce) = cur_end {
        if target.start_pct >= ce {
            return ThresholdWriteOrder::EndFirst;
        }
    }
    if let Some(cs) = cur_start {
        if target.end_pct <= cs {
            return ThresholdWriteOrder::StartFirst;
        }
    }
    ThresholdWriteOrder::StartFirst
}

/// Enforces battery longevity charge band (default 40%-80%) across all supported system batteries
/// under `<sysfs_root>/class/power_supply/*` (skipping peripheral `scope == "Device"` entries).
pub fn enforce_charge_band(
    sysfs_root: &Path,
    cfg: ChargeBandConfig,
    dry_run: bool,
) -> (ChargeBandStatus, Vec<String>) {
    let mut actions = Vec::new();
    let mut supported = false;
    let mut all_enforced = true;
    let mut actual_start: Option<u8> = None;
    let mut actual_end: Option<u8> = None;
    let mut batteries = Vec::new();

    for (name, dir) in sorted_power_supply_dirs(sysfs_root) {
        if is_peripheral_device_supply(&dir) {
            continue;
        }
        let ptype = fs::read_to_string(dir.join("type")).unwrap_or_default();
        if !ptype.trim().eq_ignore_ascii_case("Battery") {
            continue;
        }
        let start_p = dir.join("charge_control_start_threshold");
        let end_p = dir.join("charge_control_end_threshold");
        let has_start = start_p.exists();
        let has_end = end_p.exists();
        if !has_start && !has_end {
            continue;
        }

        supported = true;
        batteries.push(name.clone());

        let cur_start = if has_start { read_u8_file(&start_p) } else { None };
        let cur_end = if has_end { read_u8_file(&end_p) } else { None };

        let need_start = has_start && cur_start != Some(cfg.start_pct);
        let need_end = has_end && cur_end != Some(cfg.end_pct);

        if !dry_run && (need_start || need_end) {
            let s_str = cfg.start_pct.to_string();
            let e_str = cfg.end_pct.to_string();

            if has_start && has_end {
                let order = choose_threshold_write_order(cur_start, cur_end, cfg);
                let ok_first = match order {
                    ThresholdWriteOrder::StartFirst => {
                        let a = !need_start || write_sysfs_value(&start_p, &s_str);
                        let b = !need_end || write_sysfs_value(&end_p, &e_str);
                        a && b
                    }
                    ThresholdWriteOrder::EndFirst => {
                        let a = !need_end || write_sysfs_value(&end_p, &e_str);
                        let b = !need_start || write_sysfs_value(&start_p, &s_str);
                        a && b
                    }
                };
                if !ok_first {
                    match order {
                        ThresholdWriteOrder::StartFirst => {
                            let _ = write_sysfs_value(&end_p, &e_str);
                            let _ = write_sysfs_value(&start_p, &s_str);
                        }
                        ThresholdWriteOrder::EndFirst => {
                            let _ = write_sysfs_value(&start_p, &s_str);
                            let _ = write_sysfs_value(&end_p, &e_str);
                        }
                    }
                }
            } else if need_end {
                let _ = write_sysfs_value(&end_p, &e_str);
            } else if need_start {
                let _ = write_sysfs_value(&start_p, &s_str);
            }
        }

        let post_start = if has_start { read_u8_file(&start_p) } else { None };
        let post_end = if has_end { read_u8_file(&end_p) } else { None };
        if actual_start.is_none() {
            actual_start = post_start;
        }
        if actual_end.is_none() {
            actual_end = post_end;
        }

        let start_ok = !has_start || post_start == Some(cfg.start_pct);
        let end_ok = !has_end || post_end == Some(cfg.end_pct);
        if !(start_ok && end_ok) {
            all_enforced = false;
        } else if !dry_run && (need_start || need_end) {
            actions.push(format!(
                "charge_band:{}={}..{}%",
                name,
                post_start
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "-".to_string()),
                post_end
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "-".to_string())
            ));
        }
    }

    let status = ChargeBandStatus {
        target_start_pct: cfg.start_pct,
        target_end_pct: cfg.end_pct,
        actual_start_pct: actual_start,
        actual_end_pct: actual_end,
        supported,
        enforced: supported && all_enforced,
        batteries,
    };
    (status, actions)
}
