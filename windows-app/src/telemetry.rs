//! Real cross-platform system telemetry & durable earnings ledger reader.
//!
//! - Windows: native Win32 `GlobalMemoryStatusEx`, `GetSystemTimes`, `GetSystemPowerStatus`.
//! - Linux/Unix: `/proc/meminfo`, `/proc/loadavg`, `/sys/class/power_supply/*`.
//! - Earnings: reads durable `~/.ce-net/economy/earnings.json` (zero fabricated revenue!).

use crate::devices::BatteryInfo;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
#[cfg(target_os = "windows")]
use std::sync::Mutex;

/// KES per USD reference conversion used only for display alongside verified KES ledger totals.
pub const KES_PER_USD_DISPLAY: f64 = 129.0;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LiveTelemetry {
    pub cpu_pct: f32,
    pub ram_used_mb: u64,
    pub ram_total_mb: u64,
    pub ram_pct: f32,
    pub battery: Option<BatteryInfo>,
    pub active_job: String,
    pub heavy_compute: bool,
    pub kes_per_hr: f64,
    pub usd_per_hr: f64,
    pub today_kes: f64,
    pub monthly_proj_kes: f64,
    pub ledger_present: bool,
}

#[cfg(target_os = "windows")]
#[derive(Default)]
struct CpuPrev {
    idle: u64,
    kernel: u64,
    user: u64,
    initialized: bool,
}

#[cfg(target_os = "windows")]
static CPU_PREV: Mutex<CpuPrev> = Mutex::new(CpuPrev {
    idle: 0,
    kernel: 0,
    user: 0,
    initialized: false,
});

impl LiveTelemetry {
    pub fn sample(ce_home: &Path, throttle_pct: u32) -> Self {
        let (ram_used_mb, ram_total_mb) = sample_memory_mb();
        let ram_pct = if ram_total_mb > 0 {
            ((ram_used_mb as f32 / ram_total_mb as f32) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        let cpu_pct = sample_cpu_pct();
        let battery = sample_battery();

        let (active_job, kes_per_hr, today_kes, monthly_proj_kes, ledger_present) =
            read_earnings_ledger(ce_home, throttle_pct);

        let usd_per_hr = kes_per_hr / KES_PER_USD_DISPLAY;
        let heavy_compute = throttle_pct > 0 && (cpu_pct >= 50.0 || ram_pct >= 70.0 || active_job.contains("running"));

        Self {
            cpu_pct,
            ram_used_mb,
            ram_total_mb,
            ram_pct,
            battery,
            active_job,
            heavy_compute,
            kes_per_hr,
            usd_per_hr,
            today_kes,
            monthly_proj_kes,
            ledger_present,
        }
    }
}

fn read_earnings_ledger(ce_home: &Path, throttle_pct: u32) -> (String, f64, f64, f64, bool) {
    let mut active_job = if throttle_pct == 0 {
        "Paused by owner (0% cap)".to_string()
    } else {
        "Idle · Ready for sandboxed mesh compute".to_string()
    };

    let jobs_path = ce_home.join("economy").join("jobs.jsonl");
    if let Ok(raw) = fs::read_to_string(&jobs_path) {
        if let Some(last) = raw.lines().rev().find(|l| !l.trim().is_empty()) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(last) {
                let title = v["title"].as_str().unwrap_or("Mesh Compute Job");
                let st = v["status"].as_str().unwrap_or("idle");
                if st == "running" || st == "queued" {
                    active_job = format!("{title} ({st})");
                }
            }
        }
    }

    let ledger_path = std::env::var("CE_OS_EARNINGS_FILE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| ce_home.join("economy").join("earnings.json"));

    if let Ok(raw) = fs::read_to_string(&ledger_path) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            let kes_hr = v["kes_per_hr"].as_f64().unwrap_or(0.0).max(0.0);
            let today = v["today_kes"].as_f64().unwrap_or(0.0).max(0.0);
            let monthly = v["monthly_proj_kes"]
                .as_f64()
                .unwrap_or(kes_hr * 24.0 * 30.0)
                .max(0.0);
            return (active_job, kes_hr, today, monthly, true);
        }
    }

    (active_job, 0.0, 0.0, 0.0, false)
}

#[cfg(target_os = "windows")]
mod win_sys {
    use super::*;

    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileTime {
        dw_low_date_time: u32,
        dw_high_date_time: u32,
    }

    impl FileTime {
        fn to_u64(self) -> u64 {
            ((self.dw_high_date_time as u64) << 32) | (self.dw_low_date_time as u64)
        }
    }

    #[repr(C)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }

    extern "system" {
        fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
        fn GetSystemTimes(
            lp_idle_time: *mut FileTime,
            lp_kernel_time: *mut FileTime,
            lp_user_time: *mut FileTime,
        ) -> i32;
        fn GetSystemPowerStatus(lp_system_power_status: *mut SystemPowerStatus) -> i32;
    }

    pub fn sample_memory_mb() -> (u64, u64) {
        let mut st = MemoryStatusEx {
            dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
            dw_memory_load: 0,
            ull_total_phys: 0,
            ull_avail_phys: 0,
            ull_total_page_file: 0,
            ull_avail_page_file: 0,
            ull_total_virtual: 0,
            ull_avail_virtual: 0,
            ull_avail_extended_virtual: 0,
        };
        let ok = unsafe { GlobalMemoryStatusEx(&mut st) };
        if ok != 0 && st.ull_total_phys > 0 {
            let total_mb = st.ull_total_phys / (1024 * 1024);
            let used_mb = st.ull_total_phys.saturating_sub(st.ull_avail_phys) / (1024 * 1024);
            (used_mb, total_mb.max(1))
        } else {
            (0, 8192)
        }
    }

    pub fn sample_cpu_pct() -> f32 {
        let mut idle = FileTime::default();
        let mut kernel = FileTime::default();
        let mut user = FileTime::default();
        let ok = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
        if ok == 0 {
            return 0.0;
        }
        let i = idle.to_u64();
        let k = kernel.to_u64();
        let u = user.to_u64();
        let mut prev = CPU_PREV.lock().unwrap();
        if !prev.initialized {
            prev.idle = i;
            prev.kernel = k;
            prev.user = u;
            prev.initialized = true;
            return 0.0;
        }
        let d_idle = i.saturating_sub(prev.idle);
        let d_kernel = k.saturating_sub(prev.kernel);
        let d_user = u.saturating_sub(prev.user);
        prev.idle = i;
        prev.kernel = k;
        prev.user = u;
        let total = d_kernel.saturating_add(d_user);
        if total == 0 {
            return 0.0;
        }
        let busy = total.saturating_sub(d_idle);
        ((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
    }

    pub fn sample_battery() -> Option<BatteryInfo> {
        let mut ps = SystemPowerStatus {
            ac_line_status: 255,
            battery_flag: 128,
            battery_life_percent: 255,
            system_status_flag: 0,
            battery_life_time: 0,
            battery_full_life_time: 0,
        };
        let ok = unsafe { GetSystemPowerStatus(&mut ps) };
        if ok == 0 || (ps.battery_flag & 128) != 0 || ps.battery_life_percent > 100 {
            return None;
        }
        Some(BatteryInfo {
            pct: ps.battery_life_percent,
            charging: ps.ac_line_status == 1 || (ps.battery_flag & 8) != 0,
        })
    }
}

#[cfg(not(target_os = "windows"))]
mod win_sys {
    use super::*;

    pub fn sample_memory_mb() -> (u64, u64) {
        let (mut total_kb, mut avail_kb) = (8_388_608u64, 4_194_304u64);
        if let Ok(mi) = fs::read_to_string("/proc/meminfo") {
            for line in mi.lines() {
                if let Some(r) = line.strip_prefix("MemTotal:") {
                    total_kb = r
                        .split_whitespace()
                        .next()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(total_kb);
                } else if let Some(r) = line.strip_prefix("MemAvailable:") {
                    avail_kb = r
                        .split_whitespace()
                        .next()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(avail_kb);
                }
            }
        }
        let total_mb = (total_kb / 1024).max(1);
        let used_mb = total_kb.saturating_sub(avail_kb) / 1024;
        (used_mb, total_mb)
    }

    pub fn sample_cpu_pct() -> f32 {
        let ncpu = std::thread::available_parallelism()
            .map(|n| n.get() as f32)
            .unwrap_or(4.0);
        let load1: f32 = fs::read_to_string("/proc/loadavg")
            .ok()
            .and_then(|s| s.split_whitespace().next().and_then(|v| v.parse().ok()))
            .unwrap_or(0.0);
        ((load1 / ncpu) * 100.0).clamp(0.0, 100.0)
    }

    pub fn sample_battery() -> Option<BatteryInfo> {
        let rd = fs::read_dir("/sys/class/power_supply").ok()?;
        for ent in rd.flatten() {
            let p = ent.path();
            if fs::read_to_string(p.join("type")).ok()?.trim() == "Battery" {
                let pct = fs::read_to_string(p.join("capacity"))
                    .ok()?
                    .trim()
                    .parse::<u8>()
                    .ok()?;
                let status = fs::read_to_string(p.join("status")).unwrap_or_default();
                return Some(BatteryInfo {
                    pct: pct.min(100),
                    charging: status.trim().eq_ignore_ascii_case("Charging"),
                });
            }
        }
        None
    }
}

pub use win_sys::{sample_battery, sample_cpu_pct, sample_memory_mb};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_returns_zero_earnings_without_ledger_and_reads_real_ledger() {
        let dir = std::env::temp_dir().join(format!("ce-win-tel-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("economy")).unwrap();

        let idle = LiveTelemetry::sample(&dir, 50);
        assert!(!idle.ledger_present);
        assert_eq!(idle.kes_per_hr, 0.0);
        assert_eq!(idle.today_kes, 0.0);
        assert!(idle.ram_total_mb > 0);

        fs::write(
            dir.join("economy/earnings.json"),
            r#"{"kes_per_hr": 145.5, "today_kes": 620.0, "monthly_proj_kes": 34920.0}"#,
        )
        .unwrap();
        let active = LiveTelemetry::sample(&dir, 75);
        assert!(active.ledger_present);
        assert!((active.kes_per_hr - 145.5).abs() < 0.01);
        assert!((active.today_kes - 620.0).abs() < 0.01);

        let _ = fs::remove_dir_all(&dir);
    }
}
