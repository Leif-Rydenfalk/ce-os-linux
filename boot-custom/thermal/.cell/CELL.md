# ce-thermald (`ce://thermal/governor`)

Fundamental, always-running, zero-dependency pure-Rust thermal, battery-safe compute-pause, 40-80% charge-band longevity, and live wattage governor for all `ce-os` laptops and `ce-net` machines.

## Why It Exists
Prevents overheating, battery swelling across plugged-in datacenter laptops, and sudden host cutoffs on laptops running local AI, builds, and mesh compute workloads.

## Thermal Tiers (Default Ceiling: 75°C AC / 71°C Battery, 5°C Hysteresis)
- **NORMAL** (`< ceiling - 10°C`): 100% compute admission, turbo allowed, `CPUQuota=100%`.
- **WARM** (`ceiling - 10°C .. ceiling - 3°C`): disables CPU turbo boost, sets `balance_power`, limits compute cgroups to `65%`.
- **HOT** (`ceiling - 3°C .. ceiling + 5°C`): `admit_compute=false`, CPU `powersave` + 65% freq cap, compute cgroups `35%`, safely freezes allowlisted batch compute/LLM/compiler PIDs (`SIGSTOP` with PID start-time verification).
- **CRITICAL** (`>= ceiling + 5°C`): emergency cooldown — `admit_compute=false`, 45% freq cap, compute cgroups `15%`, freezes all allowlisted compute/build workers, max fan curve if permitted, rate-limited alert.
- **SENSOR_BLIND** (fail-closed): if hardware sensors become unreadable, automatically enters safe throttled mode (`admit_compute=false`, `no_turbo=1`, `60%` compute cap).

## Battery-Safe Compute-Pause (`BatteryConserve`)
- On AC loss or battery discharging, **NEVER** initiates host shutdown or halt.
- Immediately enters `BatteryConserve`: sets `admit_compute=false`, switches CPU governor to `powersave`, disables turbo, safely `SIGSTOP`s allowlisted batch compute/LLM worker PIDs (with `/proc/<pid>/stat` start-time verification), and keeps desktop/UI/comms 100% alive.
- Resumes (`SIGCONT` + `admit_compute=true`) only after configurable AC-stable hysteresis (default `15s`, `--ac-stable-secs`) to survive grid power flicker (e.g. Nairobi power flicker).

## 40-80% Charge-Band Longevity
- Enforces `charge_control_start_threshold=40` and `charge_control_end_threshold=80` (configurable via `--charge-band START-END` or `/etc/ce-os/network.toml`) across supported batteries with kernel-safe `start < end` write ordering so plugged-in datacenter laptops never swell batteries.

## Live Wattage Governor & Telemetry
- Measures live system wattage (`watts_now`) from battery `power_now` / `current_now * voltage_now`, AC/USB-PD supply, Intel/AMD RAPL (`intel-rapl:*`), and `hwmon` power sensors.
- Optional site wattage cap (`--power-budget-watts` / `power_budget_watts` in `/etc/ce-os/network.toml`) with 10% cooldown hysteresis.
- Exports `watts_now`, `ac_online`, `battery_pct`, `battery_conserve_active`, `charge_band`, and `power_budget_watts` in `/run/ce-os/thermal-state.json` and loopback-only HTTP API (`127.0.0.1:0`, port in `/run/ce-os/thermal.port`): `GET /health`, `GET /api/thermal`.
- CLI: `ce-thermald probe | daemon [--ceiling 75] [--ac-stable-secs 15] [--charge-band 40-80] [--power-budget-watts W] [--sysfs-root /sys] [--once]`
