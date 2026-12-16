# ce-thermald (`ce://thermal/governor`)

Fundamental, always-running, zero-dependency pure-Rust thermal governor and fail-safe compute throttle daemon for all `ce-os` laptops and `ce-net` machines.

## Why It Exists
Prevents overheating, battery thermal damage, and sudden thermal shutdowns on laptops running local AI, builds, and mesh compute workloads.

## Thermal Tiers (Default Ceiling: 75°C AC / 71°C Battery, 5°C Hysteresis)
- **NORMAL** (`< ceiling - 10°C`): 100% compute admission, turbo allowed, `CPUQuota=100%`.
- **WARM** (`ceiling - 10°C .. ceiling - 3°C`): disables CPU turbo boost, sets `balance_power`, limits compute cgroups to `65%`.
- **HOT** (`ceiling - 3°C .. ceiling + 5°C`): `admit_compute=false`, CPU `powersave` + 65% freq cap, compute cgroups `35%`, safely freezes allowlisted batch compute/LLM/compiler PIDs (`SIGSTOP` with PID start-time verification).
- **CRITICAL** (`>= ceiling + 5°C`): emergency cooldown — `admit_compute=false`, 45% freq cap, compute cgroups `15%`, freezes all allowlisted compute/build workers, max fan curve if permitted, rate-limited alert to `#systems`.
- **SENSOR_BLIND** (fail-closed): if hardware sensors become unreadable, automatically enters safe throttled mode (`admit_compute=false`, `no_turbo=1`, `60%` compute cap).

## Outputs
- Atomic JSON state: `/run/ce-os/thermal-state.json` (and `/var/lib/ce-os/thermal-state.json`)
- Loopback-only read-only HTTP API (`127.0.0.1:0`, port in `/run/ce-os/thermal.port`): `GET /health`, `GET /api/thermal`
- CLI: `ce-thermald probe` | `ce-thermald daemon [--ceiling 75] [--once]`
