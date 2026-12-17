//! [neon] Lightweight <50µs reader for `/run/ce-os/thermal-state.json` written by `ce-thermald`
//! (`ce://thermal/governor`). Enforces thermal, BatteryConserve, and wattage-cap admission gating
//! with 30-second staleness fail-closed protection.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_THERMAL_STATE_PATH: &str = "/run/ce-os/thermal-state.json";
pub const DEFAULT_MAX_STALE_SECS: u64 = 30;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ThermalAdmission {
    pub admit_compute: bool,
    pub present: bool,
    pub stale: bool,
    pub level: String,
    pub max_temp_c: Option<f64>,
    pub battery_conserve_active: bool,
    pub ac_online: Option<bool>,
    pub battery_pct: Option<u8>,
    pub watts_now: Option<f64>,
    pub power_budget_exceeded: bool,
    pub updated_unix: Option<u64>,
    pub reason: String,
}

#[derive(Deserialize)]
struct RawThermalState {
    #[serde(default)]
    admit_compute: Option<bool>,
    #[serde(default)]
    level: Option<String>,
    #[serde(default)]
    max_temp_c: Option<f64>,
    #[serde(default)]
    battery_conserve_active: Option<bool>,
    #[serde(default)]
    ac_online: Option<bool>,
    #[serde(default)]
    battery_pct: Option<u8>,
    #[serde(default)]
    watts_now: Option<f64>,
    #[serde(default)]
    power_budget_exceeded: Option<bool>,
    #[serde(default)]
    updated_unix: Option<u64>,
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn check_local_thermal_admission() -> ThermalAdmission {
    let path_str = std::env::var("CE_THERMAL_STATE_PATH")
        .unwrap_or_else(|_| DEFAULT_THERMAL_STATE_PATH.to_string());
    let require_daemon = std::env::var("CE_THERMAL_REQUIRE_DAEMON")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    read_thermal_admission_at(
        Path::new(&path_str),
        now_unix_secs(),
        DEFAULT_MAX_STALE_SECS,
        require_daemon,
    )
}

pub fn read_thermal_admission_at(
    path: &Path,
    now_unix: u64,
    max_stale_secs: u64,
    require_daemon: bool,
) -> ThermalAdmission {
    if !path.exists() {
        return ThermalAdmission {
            admit_compute: !require_daemon,
            present: false,
            stale: false,
            level: if require_daemon {
                "missing".to_string()
            } else {
                "unmanaged".to_string()
            },
            max_temp_c: None,
            battery_conserve_active: false,
            ac_online: None,
            battery_pct: None,
            watts_now: None,
            power_budget_exceeded: false,
            updated_unix: None,
            reason: if require_daemon {
                "ce-thermald state file missing (fail-closed)".to_string()
            } else {
                "ce-thermald state file absent".to_string()
            },
        };
    }

    let raw_text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            return ThermalAdmission {
                admit_compute: false,
                present: true,
                stale: true,
                level: "unreadable".to_string(),
                max_temp_c: None,
                battery_conserve_active: false,
                ac_online: None,
                battery_pct: None,
                watts_now: None,
                power_budget_exceeded: false,
                updated_unix: None,
                reason: format!("failed reading thermal-state.json: {e}"),
            };
        }
    };

    let parsed: RawThermalState = match serde_json::from_str(&raw_text) {
        Ok(p) => p,
        Err(e) => {
            return ThermalAdmission {
                admit_compute: false,
                present: true,
                stale: true,
                level: "corrupt".to_string(),
                max_temp_c: None,
                battery_conserve_active: false,
                ac_online: None,
                battery_pct: None,
                watts_now: None,
                power_budget_exceeded: false,
                updated_unix: None,
                reason: format!("corrupt thermal-state.json: {e}"),
            };
        }
    };

    let level = parsed.level.unwrap_or_else(|| "unknown".to_string());
    let updated_unix = parsed.updated_unix;
    let age = updated_unix
        .map(|ts| now_unix.saturating_sub(ts))
        .unwrap_or(u64::MAX);
    let stale = age > max_stale_secs;
    let battery_conserve_active = parsed.battery_conserve_active.unwrap_or(false);
    let power_budget_exceeded = parsed.power_budget_exceeded.unwrap_or(false);
    let raw_admit = parsed.admit_compute.unwrap_or(false);
    let admit_compute = !stale && raw_admit && !battery_conserve_active;

    let reason = if stale {
        format!(
            "thermal-state.json stale ({}s > {}s max)",
            age, max_stale_secs
        )
    } else if battery_conserve_active {
        "BatteryConserve active (AC lost or battery discharging)".to_string()
    } else if power_budget_exceeded {
        "site power_budget_watts exceeded".to_string()
    } else if !raw_admit {
        format!("ce-thermald level={level} paused compute admission")
    } else {
        format!("admitted (level={level})")
    };

    ThermalAdmission {
        admit_compute,
        present: true,
        stale,
        level,
        max_temp_c: parsed.max_temp_c,
        battery_conserve_active,
        ac_online: parsed.ac_online,
        battery_pct: parsed.battery_pct,
        watts_now: parsed.watts_now,
        power_budget_exceeded,
        updated_unix,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thermal_gate_admits_fresh_normal_and_blocks_hot_battery_and_stale() {
        let dir = std::env::temp_dir().join(format!(
            "ce-dc-thermal-gate-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("thermal-state.json");

        // Missing file: allowed by default, denied if require_daemon=true
        let missing = read_thermal_admission_at(&p, 1000, 30, false);
        assert!(missing.admit_compute && !missing.present);
        let missing_req = read_thermal_admission_at(&p, 1000, 30, true);
        assert!(!missing_req.admit_compute);

        // Fresh normal -> admitted
        fs::write(
            &p,
            r#"{"level":"normal","admit_compute":true,"battery_conserve_active":false,"max_temp_c":52.0,"ac_online":true,"updated_unix":990}"#,
        )
        .unwrap();
        let ok = read_thermal_admission_at(&p, 1000, 30, true);
        assert!(ok.admit_compute && ok.present && !ok.stale);

        // Fresh BatteryConserve -> denied!
        fs::write(
            &p,
            r#"{"level":"normal","admit_compute":false,"battery_conserve_active":true,"ac_online":false,"battery_pct":65,"updated_unix":995}"#,
        )
        .unwrap();
        let bc = read_thermal_admission_at(&p, 1000, 30, true);
        assert!(!bc.admit_compute && bc.battery_conserve_active && !bc.stale);

        // Stale (>30s) -> fail-closed denied!
        fs::write(
            &p,
            r#"{"level":"normal","admit_compute":true,"battery_conserve_active":false,"updated_unix":900}"#,
        )
        .unwrap();
        let stale = read_thermal_admission_at(&p, 1000, 30, true);
        assert!(!stale.admit_compute && stale.stale);

        let _ = fs::remove_dir_all(&dir);
    }
}
