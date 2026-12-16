//! [neon] Battery-Safe Compute-Pause (`BatteryConserve`), 40-80% Charge-Band Longevity,
//! and Live Wattage Governor for `ce-thermald` (`ce://thermal/governor`).
//!
//! Safety invariants:
//! - NEVER calls or triggers host power-off/shutdown/halt on AC loss or battery discharge.
//! - On AC loss or battery discharging, enters `BatteryConserve` immediately:
//!   `admit_compute = false`, CPU governor -> `powersave`, turbo disabled, allowlisted batch
//!   compute/LLM workers paused (`SIGSTOP` with PID start-time verification), desktop/UI/comms
//!   kept 100% alive.
//! - Resumes (`SIGCONT` + `admit_compute = true`) only after configurable AC-stable hysteresis
//!   (default 15s) so power grid flicker (e.g. Nairobi power flicker) never thrashes workloads.
//! - Enforces safe 40%-80% battery longevity charge band via Linux sysfs
//!   `charge_control_{start,end}_threshold` where supported, with `start < end` write ordering.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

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
/// Immediately pauses compute on AC loss or battery discharging, and requires continuous
/// stable AC (not discharging) for `hysteresis_secs` (default 15s) before resuming.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatteryConserveGovernor {
    pub active: bool,
    pub hysteresis_secs: u64,
    ac_stable_since_secs: Option<u64>,
    pub ac_stable_secs: u64,
}

impl BatteryConserveGovernor {
    pub fn new(hysteresis_secs: u64) -> Self {
        Self {
            active: false,
            hysteresis_secs: hysteresis_secs
                .clamp(MIN_AC_STABLE_HYSTERESIS_SECS, MAX_AC_STABLE_HYSTERESIS_SECS),
            ac_stable_since_secs: None,
            ac_stable_secs: 0,
        }
    }

    pub fn update(
        &mut self,
        ac_online: bool,
        battery_discharging: bool,
        now_mono_secs: u64,
    ) -> BatteryTransition {
        let on_battery_or_draining = !ac_online || battery_discharging;
        if on_battery_or_draining {
            let entered = !self.active;
            self.active = true;
            self.ac_stable_since_secs = None;
            self.ac_stable_secs = 0;
            return if entered {
                BatteryTransition::Entered
            } else {
                BatteryTransition::Active
            };
        }

        if !self.active {
            self.ac_stable_since_secs = None;
            self.ac_stable_secs = 0;
            return BatteryTransition::Inactive;
        }

        let since = *self.ac_stable_since_secs.get_or_insert(now_mono_secs);
        let stable = now_mono_secs.saturating_sub(since);
        self.ac_stable_secs = stable;
        if stable >= self.hysteresis_secs {
            self.active = false;
            self.ac_stable_since_secs = None;
            BatteryTransition::Exited
        } else {
            BatteryTransition::WaitingAcStable {
                stable_secs: stable,
                required_secs: self.hysteresis_secs,
            }
        }
    }
}

/// Pure, deterministic site wattage budget governor with 10% cooldown hysteresis.
#[derive(Clone, Debug)]
pub struct PowerBudgetGovernor {
    pub budget_watts: Option<f64>,
    pub exceeded: bool,
    pub severe: bool,
}

impl PowerBudgetGovernor {
    pub fn new(budget_watts: Option<f64>) -> Self {
        let sanitized = budget_watts.filter(|w| w.is_finite() && *w >= MIN_POWER_BUDGET_WATTS);
        Self {
            budget_watts: sanitized,
            exceeded: false,
            severe: false,
        }
    }

    pub fn update(&mut self, watts_now: Option<f64>) {
        let (Some(cap), Some(w)) = (self.budget_watts, watts_now) else {
            self.exceeded = false;
            self.severe = false;
            return;
        };
        if !w.is_finite() || w < 0.0 {
            return;
        }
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
                    let delta_uj = if energy_uj >= prev.energy_uj {
                        energy_uj - prev.energy_uj
                    } else if prev.max_range_uj > prev.energy_uj {
                        (prev.max_range_uj - prev.energy_uj).saturating_add(energy_uj)
                    } else {
                        0
                    };
                    let watts = (delta_uj as f64) / (dt * 1_000_000.0);
                    if watts.is_finite() && (0.0..=2000.0).contains(&watts) {
                        total_watts += watts;
                        got_delta = true;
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
        || t.eq_ignore_ascii_case("USB_C")
        || t.eq_ignore_ascii_case("USB_DCP")
        || t.eq_ignore_ascii_case("USB_CDP")
        || t.eq_ignore_ascii_case("USB_ACA")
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

fn read_hwmon_power_watts(sysfs_root: &Path) -> (Option<f64>, f64) {
    let hwmon_dir = sysfs_root.join("class/hwmon");
    let Ok(entries) = fs::read_dir(&hwmon_dir) else {
        return (None, 0.0);
    };
    let mut total_w = 0.0f64;
    let mut gpu_w = 0.0f64;
    let mut saw_any = false;

    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();

    for dir in dirs {
        let chip = fs::read_to_string(dir.join("name"))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let is_gpu = chip.contains("amdgpu") || chip.contains("nouveau") || chip.contains("i915") || chip.contains("xe");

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
                if is_gpu {
                    gpu_w += w;
                }
                saw_any = true;
            }
        }
    }

    if saw_any {
        (Some(round_2(total_w)), round_2(gpu_w))
    } else {
        (None, 0.0)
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

/// Probes AC online status, battery discharging & percentage, live system wattage, and
/// current battery charge-band thresholds from an injectable Linux sysfs root.
pub fn probe_power_from_sysfs(
    sysfs_root: &Path,
    charge_cfg: ChargeBandConfig,
    rapl: &mut RaplTracker,
    now_secs: f64,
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
        let ptype = fs::read_to_string(dir.join("type")).unwrap_or_default();
        if is_ac_supply_type(&ptype) {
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
    let (hwmon_watts, gpu_hwmon_watts) = read_hwmon_power_watts(sysfs_root);

    let watts_now = if battery_discharging && battery_watts.map_or(false, |w| w > 0.05) {
        battery_watts.map(round_2)
    } else if ac_watts.map_or(false, |w| w > 0.05) {
        ac_watts.map(round_2)
    } else if let Some(rw) = rapl_watts.filter(|&w| w > 0.05) {
        Some(round_2(rw + gpu_hwmon_watts))
    } else if hwmon_watts.map_or(false, |w| w > 0.05) {
        hwmon_watts.map(round_2)
    } else if let Some(bw) = battery_watts {
        Some(round_2(bw))
    } else if let Some(rw) = rapl_watts {
        Some(round_2(rw))
    } else {
        hwmon_watts.map(round_2)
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
    // If raising target_start >= current_end, raise end first so `start < end` stays valid.
    if let Some(ce) = cur_end {
        if target.start_pct >= ce {
            return ThresholdWriteOrder::EndFirst;
        }
    }
    // If lowering target_end <= current_start, lower start first so `start < end` stays valid.
    if let Some(cs) = cur_start {
        if target.end_pct <= cs {
            return ThresholdWriteOrder::StartFirst;
        }
    }
    ThresholdWriteOrder::StartFirst
}

/// Enforces battery longevity charge band (default 40%-80%) across all supported batteries
/// under `<sysfs_root>/class/power_supply/*`.
///
/// Safe & idempotent:
/// - Skips writing when thresholds already match target.
/// - Respects kernel `start < end` write-ordering invariant.
/// - Handles end-only laptops (e.g. ASUS/Framework) and unsupported laptops gracefully.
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
                    // Fallback reverse order in case driver state drifted between read & write.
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
                post_start.map(|v| v.to_string()).unwrap_or_else(|| "-".to_string()),
                post_end.map(|v| v.to_string()).unwrap_or_else(|| "-".to_string())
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
