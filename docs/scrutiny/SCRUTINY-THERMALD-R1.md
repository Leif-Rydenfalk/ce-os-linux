# [neon] Independent Adversarial Scrutiny Report — `ce-thermald` (`ce-os-linux@6e4f045`, R1)

- **Date:** 2026-12-16 UTC
- **Scrutinizer:** `scrutinizer-thermald-r1` (independent read-only adversarial review)
- **Target:** `ce-os-linux@6e4f045` (`boot-custom/thermal/src/main.rs`, `boot-custom/thermal/ce-thermald.service`, `boot-custom/bake-custom-os-layer.sh`, `boot-custom/out/zzzzzzz-ce-os-custom.squashfs`, plus admission consumers `ce-datacenter-cell`, `ce-gpu-fabric`, `ce-market`)
- **Verdict:** **FAIL (`score: 44/100`, `would_client_cancel: true`)**

## Executive Summary

The pure-Rust zero-crate hysteresis core (`compute_next_level`) is clean, `cargo test` passes `7/7`, and the stripped static `x86_64` `ce-thermald` binary (`547,648` bytes) is verified byte-identical inside `boot-custom/out/zzzzzzz-ce-os-custom.squashfs` alongside all 8 other packaged static `x86_64` binaries.

However, `ce-thermald` **cannot ship as-is** due to **4 P0 CRITICAL blockers** and **4 P1 HIGH defects**:
1. **Guaranteed 60-second early-boot crash-loop panic** (`Instant::now() - Duration::from_secs(60)` at `sysinit.target` with `panic = "abort"`).
2. **0/3 mesh compute admission consumers wired** (`ce-datacenter-cell`, `ce-gpu-fabric`, `ce-market` have zero reads of `/run/ce-os/thermal-state.json` / `admit_compute`).
3. **Permanent `SensorBlind` compute lockout on Cloud VMs & QEMU** (verified live on Hetzner KVM `foreman-ops-1`: `sensor_count: 0` -> `admit_compute: false` permanently after 10s; meanwhile bare-metal `probe` falsely reports `normal`).
4. **Unsafe global `SIGSTOP` on `"node"` & permanent `T`-state freeze on daemon crash/restart** (freezes interactive desktop/Electron/agent Node processes, stores `frozen_pids` in RAM only, and uses TOCTOU-prone `kill()`).

| Scrutiny Area | Result | Score | Summary |
|---|---|---:|---|
| (1) sysfs / cgroup / `SIGSTOP` / systemd / NVIDIA GPU | **FAIL** | 12 / 35 | Early-boot panic, unsafe `SIGSTOP` on `node` + permanent freeze on crash, dead+wrong cgroup quotas, zero NVIDIA support, `probe` state overwrite |
| (2) Cloud VM vs bare-metal `sensor_blind` | **FAIL** | 4 / 20 | No virtualization detection; cloud VMs lock out compute after 10s; bare-metal `probe` ignores sensor loss |
| (3) `/run/ce-os/thermal-state.json` `admit_compute` wiring | **FAIL** | 0 / 25 | 0 of 3 (`ce-datacenter-cell`, `ce-gpu-fabric`, `ce-market`) read `thermal-state.json` or `admit_compute` |
| (4) `cargo test` + static `x86_64` binary in SquashFS | **PARTIAL PASS** | 18 / 20 | 7/7 tests pass; pure static `x86_64` ELF byte-matches squashfs + valid SHA-256; minor git-tracking & test coverage gaps |
| Bonus: Architecture & Hygiene (zero-crate core, atomic rename intent, hysteresis math) | **PASS** | 10 / — | Deducted via P0–P3 findings above -> **Total: 44 / 100** |

---

## Findings

### P0 — CRITICAL (Ship-Blockers)

#### 1. `THERM-P0-01` — Guaranteed Early-Boot Crash-Loop Panic (`uptime < 60s`)
- **Where:** `boot-custom/thermal/src/main.rs:1020`, `boot-custom/thermal/ce-thermald.service:5,7,13-14,27`, `boot-custom/thermal/Cargo.toml:10`
- **Defect:**
  ```rust
  let mut last_write = Instant::now() - Duration::from_secs(60);
  ```
  On Linux, `Instant::now()` uses `CLOCK_MONOTONIC` (which starts at `0` at kernel boot). Because `ce-thermald.service` sets `DefaultDependencies=no`, `After=local-fs.target`, `WantedBy=sysinit.target`, it starts within ~2–5 seconds of boot. Subtracting `60s` from an `Instant` when `uptime < 60s` panics in Rust std (`overflow when subtracting duration from instant`). With `panic = "abort"` and `Restart=always; RestartSec=2`, `ce-thermald` **crash-loops ~25–30 times on every laptop boot** (only masked on dev host `foreman-ops-1` whose `/proc/uptime` is `2,945,322s`).
- **Fix:** Replace with `let mut last_write: Option<Instant> = None;` and check `last_write.map_or(true, |t| t.elapsed() >= Duration::from_secs(5))`. Add a unit test ensuring startup never subtracts from `Instant::now()`.

#### 2. `THERM-P0-02` — Zero `admit_compute` Wiring in `ce-datacenter-cell`, `ce-gpu-fabric`, and `ce-market`
- **Where:**
  - `datacenter/src/main.rs:318-452` (`run_announce_cli`), `datacenter/src/lib.rs` (`plan_qwen4_fleet`, `plan_gpu_rpc_pool`)
  - `kernel/ce-gpu-fabric/src/dispatch.rs:290-442` (`handle_list_devices`, `handle_acquire_lease`)
  - `boot-custom/market/src/main.rs:3076-3106` (`probe_compute_earnings`)
- **Proof:** `grep -rn "thermal-state\|admit_compute" /home/asdfghj/dev/ce-os-linux/` returns hits **only** inside `boot-custom/thermal/`.
- **Impact:**
  - **`ce-datacenter-cell`:** `announce --broadcast --registry` unconditionally advertises `CeDisc1CapAdvert` even when the laptop is `Hot`/`Critical`/`SensorBlind`; fleet planners do not filter thermally throttled workers.
  - **`ce-gpu-fabric`:** `dispatch.rs:431-441` only checks `if let (Some(max_t), Some(cur_t)) = (guard.owner_ceiling.max_temp_celsius, dev.temp_celsius)`. On CPU/iGPU laptops where `dev.temp_celsius` is `None`, the thermal guard is **completely bypassed**; even with a GPU temp, it ignores CPU package temp, battery `-4°C` ceiling, 5°C hysteresis, and `SensorBlind`.
  - **`ce-market`:** `probe_compute_earnings()` reports AC power status only; neither gates compute sharing nor surfaces `thermal-state.json` pause status in the cockpit UI.
- **Fix:** Implement a shared <50µs reader for `/run/ce-os/thermal-state.json` (with staleness check, e.g., `now - updated_unix <= 30`, and fail-safe policy when daemon is absent/stale) and wire it into:
  1. `ce-datacenter-cell`: refuse/withdraw `announce` (or advertise `admit_compute: false` / `thermal_paused: true`) and exclude non-admitting workers in `plan_qwen4_fleet` / `plan_gpu_rpc_pool`.
  2. `ce-gpu-fabric`: reject `AcquireLease` with `OWNER_CEILING_THERMAL` when `admit_compute == false` (before device-temp check) and mark node unavailable in `ListDevices`.
  3. `ce-market`: include live thermal level, `max_temp_c`, and `admit_compute` in `/api/compute/earnings`, pausing advertised compute earnings/admission when `admit_compute == false`.

#### 3. `THERM-P0-03` — Cloud VM / QEMU Permanent `SensorBlind` Compute Lockout vs Bare-Metal `probe` False-Normal
- **Where:** `boot-custom/thermal/src/main.rs:263-269,378-498,1024-1038`
- **Proof (live on `foreman-ops-1`):**
  - `systemd-detect-virt` -> `kvm`; `/sys/class/dmi/id/sys_vendor` -> `Hetzner`, `product_name` -> `vServer`.
  - `/sys/class/hwmon` is empty; `/sys/class/thermal` contains only `cooling_device0..15` (0 `thermal_zone*`).
  - `cargo run -- probe` outputs: `"level":"normal","max_temp_c":null,"admit_compute":true,"sensor_count":0`.
  - In `daemon` mode, after `10s` (`SENSOR_BLIND_AFTER_SECS`), `compute_next_level()` transitions permanently to `ThermalLevel::SensorBlind` (`admit_compute: false`, `quota: 60%`, `freq_cap: 75%`).
- **Impact:** Once `admit_compute` is wired, **every cloud VM (Hetzner/AWS/GCP) and QEMU test VM permanently stops admitting compute jobs 10 seconds after boot**. Conversely, one-shot `ce-thermald probe` on a bare-metal laptop with dead sensors falsely reports `"level":"normal","admit_compute":true` because `missing_secs == 0`.
- **Fix:**
  - Add virtualization detection (`is_virtualized()`: `/sys/class/dmi/id/{sys_vendor,product_name,board_vendor}`, `/proc/cpuinfo` `hypervisor` flag, `/sys/hypervisor`, `/.dockerenv`, `/run/systemd/container`) plus an explicit `--vm-policy auto|passthrough|fail-closed` / `network.toml` override.
  - On virtualized guests with 0 sensors at boot: report `virtual_host` (or `normal` with `virtualized: true, host_managed_thermal: true`), keep `admit_compute: true`, and skip futile cpufreq/fan writes — **except** if GPU sensors (e.g. `nvidia-smi` on GPU cloud VMs) are present, which must still be governed.
  - On bare-metal with 0 sensors: `probe` must report `sensor_blind` (`admit_compute: false`) immediately instead of `normal`.

#### 4. `THERM-P0-04` — Unsafe Global `SIGSTOP` on `"node"` & Permanent `T`-State Freeze on Crash/Restart
- **Where:** `boot-custom/thermal/src/main.rs:50-70,787-841`
- **Defects:**
  1. **Unscoped `"node"` / `"xz"` / `"zstd"` freezing (`main.rs:66-69`):** `freeze_allowlisted_workers()` scans all of `/proc` globally without checking cgroup, UID, TTY, or parent/ancestor relationship. Freezing `"node"` freezes desktop Electron apps, VS Code, local web UIs, and AI agent CLIs; freezing `"xz"`/`"zstd"` stalls `dpkg`/`apt`/OTA decompression mid-transaction.
  2. **Permanent freeze on daemon crash / `SIGKILL` / restart:** `frozen_pids` is stored solely in memory (`HashMap<i32, u64>`). If `ce-thermald` panics (`panic = "abort"`), is OOM-killed, or restarted by systemd/OTA while PIDs are stopped, the new instance starts with an empty map and **never sends `SIGCONT`**. All previously stopped workers (e.g., multi-GB `llama-server`) remain permanently frozen in `T` state holding RAM until reboot.
  3. **TOCTOU & stale map bugs:** Uses raw `kill(pid, SIGSTOP/SIGCONT)` after reading `/proc/<pid>/stat` (race window for PID reuse instead of Linux `pidfd_open` + `pidfd_send_signal`); never prunes exited PIDs from `self.frozen_pids` while staying in `Hot`/`Critical`, causing inflated `frozen_pids` counts and causing reused PIDs of new workers to be skipped (`contains_key(&pid)` at line 798).
- **Fix:**
  - Restrict `SIGSTOP` strictly to processes inside governed cgroups (`/proc/<pid>/cgroup` matching `ce-compute.slice` or `ce-build.slice`), and remove unscoped `"node"`, `"xz"`, `"zstd"` from global allowlisting.
  - Persist `frozen_pids` (`pid`, `starttime`) atomically to `/run/ce-os/thermal-frozen.json`; on daemon startup, immediately load and thaw any orphaned stopped PIDs (verified by `starttime`) when not Hot/Critical.
  - Prefer `pidfd_open` + `pidfd_send_signal` (or re-verify `starttime` immediately after `SIGSTOP` and thaw if mismatched), never freeze ancestors/session leaders of protected/desktop processes, and prune dead/reused PIDs from `frozen_pids` every tick.

---

### P1 — HIGH

#### 5. `THERM-P1-01` — Blind to Proprietary NVIDIA GPUs & Zero GPU Power-Limit Control
- **Where:** `boot-custom/thermal/src/main.rs:378-498,664-781`
- **Defect:** Proprietary NVIDIA Linux drivers do **not** expose GPU temperature via `/sys/class/hwmon` or `/sys/class/thermal`. `ce-thermald` has zero `nvidia-smi` (or NVML) probing and zero GPU power-limit throttling (`nvidia-smi -pl <watts>` / AMD `hwmon/*/power1_cap`), even though `ce-gpu-fabric` (`driver.rs:532`) and `ce-datacenter-cell` (`lib.rs:1343`) already probe `nvidia-smi`. A CUDA workload can drive an NVIDIA laptop GPU to 95°C while CPU stays at 55°C and `ce-thermald` reports `Normal` / `admit_compute: true`.
- **Fix:** Add bounded-timeout `nvidia-smi --query-gpu=index,temperature.gpu,power.draw,power.limit,power.min_limit,power.default_limit --format=csv,noheader,nounits` probing (only when `/dev/nvidiactl` exists, rate-limited e.g. every 2–5s) + optional power-limit capping (`nvidia-smi -i <idx> -pl <watts>`) and AMD `power1_cap` writes in Warm/Hot/Critical, restoring default power limit on Normal/exit. Raise `MemoryMax` in `ce-thermald.service` (e.g. `64M`) if spawning `nvidia-smi` to avoid OOMing the daemon.

#### 6. `THERM-P1-02` — Cgroup Quotas Are 100% Dead Code AND Miscalculated by `num_cpus`
- **Where:** `boot-custom/thermal/src/main.rs:738-760`, `boot-custom/bake-custom-os-layer.sh:461-471`, all `boot-custom/*/*.service`
- **Defects:**
  1. **Dead code:** `grep -rn "Slice=" boot-custom/` returns **0 matches**. No service (`ce-gpu-fabric.service`, `ce-market.service`, `ce-mesh-autojoin.service`, `ce-build-node.service`, etc.) specifies `Slice=ce-compute.slice`, `Slice=ce-agent.slice`, or `Slice=ce-build.slice`. Systemd does not create `/sys/fs/cgroup/ce-*.slice` until an active unit runs in it, so `apply_cgroup_quotas()` silently does nothing (`applied == 0`).
  2. **Multi-core `cpu.max` math bug:** Writing `65000 100000` sets a quota of **65% of 1 CPU core**, not 65% of machine CPUs (on an 8-core laptop, Warm = 8.1% total CPU; Critical `15000 100000` = 1.8% total CPU).
- **Fix:** Assign compute/build/agent services to `Slice=ce-compute.slice` / `ce-build.slice` / `ce-agent.slice`, and scale `cpu.max` by `std::thread::available_parallelism()` (`cores * period_us * pct / 100`).

#### 7. `THERM-P1-03` — `ce-thermald probe` & `--dry-run` Clobber Live Daemon State Files + Fixed `.tmp` Race
- **Where:** `boot-custom/thermal/src/main.rs:919-932,978,1067-1071,1132-1136`
- **Defect:**
  - `ce-thermald probe` sets `cfg.dry_run = true` and `once = true`, then executes lines 1067–1071, **overwriting `/run/ce-os/thermal-state.json` and `/var/lib/ce-os/thermal-state.json`**! If the live daemon is in `Critical`, `Hot` (hysteresis), `SensorBlind`, or has `frozen_pids > 0`, running `ce-thermald probe` clobbers the state files with a fresh `Normal` / `frozen_pids: 0` snapshot.
  - `write_file_atomic()` uses a fixed temp path `path.with_extension("json.tmp")` (no PID/nonce), creating a concurrent truncation/rename race between daemon and `probe` (and naming `/run/ce-os/thermal.port`'s temp file `thermal.json.tmp`).
- **Fix:** Do NOT write `state_path`, `backup_state_path`, or `port_file` when `cmd == "probe"` or `cfg.dry_run == true` (unless an explicit `--state-path` was passed). Use unique temp filenames (`format!("{}.{}.tmp", path.display(), std::process::id())`) with `0o644` permissions.

#### 8. `THERM-P1-04` — Systemd Unit Readiness/Shutdown Hygiene, `intel_pstate` `"schedutil"` Bug, Boot Turbo Override & Silent Non-Root Failure
- **Where:** `boot-custom/thermal/ce-thermald.service:5-24`, `boot-custom/thermal/src/main.rs:652-732`
- **Defects:**
  1. `ce-thermald.service` uses `Type=simple` with `Before=ce-market.service ce-gpu-fabric.service ...`, which does not wait for `/run/ce-os/thermal-state.json` to be written before dependents start.
  2. `DefaultDependencies=no` omits `Conflicts=shutdown.target` and `Before=shutdown.target`, so systemd may skip clean `SIGTERM` delivery (and `restore_on_exit()`) on shutdown.
  3. `CapabilityBoundingSet=CAP_SYS_ADMIN CAP_KILL CAP_DAC_OVERRIDE` omits `CAP_SYS_PTRACE` (if `/proc` is mounted with `hidepid=2`, reading other users' `/proc/<pid>/stat` fails).
  4. `apply_cpu_controls()` runs on initial startup (`last_applied == None` -> `Normal`), **forcibly writing `no_turbo=0`, `amd_boost=1`, `epp=balance_performance`, and `scaling_max_freq=cpuinfo_max_freq`**, overriding BIOS/user caps and forcing turbo ON even on battery!
  5. Hardcoding `scaling_governor = "schedutil"` for `Normal` fails with `EINVAL` on modern Intel laptops running active-mode `intel_pstate` (which only accepts `powersave` and `performance`). Original governor/EPP/turbo/max_freq are never saved before throttling.
  6. Non-root runs silently swallow all `write_sysfs` / `write_file_atomic` / `kill` `EACCES`/`EPERM` errors with zero stderr warning.
- **Fix:** Save original `no_turbo`/`boost`/governor/EPP/`scaling_max_freq` lazily before first throttle (never mutate sysfs on initial `Normal` boot); add `Conflicts=shutdown.target` + `Before=shutdown.target`; emit a one-time warning when running non-root or when sysfs/state writes fail; consider `Type=notify` (raw `sd_notify` over `NOTIFY_SOCKET` Unix datagram is ~15 lines of std Rust).

---

### P2 — MEDIUM

#### 9. `THERM-P2-01` — Linux 15-Byte `TASK_COMM_LEN` Truncation Breaks `PROTECTED_PROCS` Matching
- **Where:** `boot-custom/thermal/src/main.rs:83,92,348-351`
- **Defect:** `"ce-reverse-access"` (17 chars) and `"ce-wayland-shell"` (16 chars) exceed Linux `/proc/<pid>/stat` `comm` limit (15 chars -> `"ce-reverse-acce"`, `"ce-wayland-shel"`). Exact comparison `p == c` in `is_protected_process()` never matches them on Linux (missed by unit tests because tests pass untruncated names).
- **Fix:** Compare against 15-byte truncated prefix (or also inspect `/proc/<pid>/exe` basename).

#### 10. `THERM-P2-02` — Unfiltered `hwmon` `temp*_fault` / Phantom `127°C` Readings & Mixed-Domain Single Ceiling
- **Where:** `boot-custom/thermal/src/main.rs:393,420-435,487-490`
- **Defect:** `probe_hardware()` ignores `temp*_fault` (`== 1` indicates open/broken thermistor) and accepts `5.0..=130.0`, which admits common unpopulated SuperIO/SMBus `127.0°C` (`0x7F`) phantom sensors — permanently locking healthy hardware in `Critical`. It also applies the single 75°C CPU ceiling blindly to NVMe/GPU-hotspot/WiFi sensors.
- **Fix:** Skip any `hwmon` sensor where `{stem}_fault` reads `"1"`; reject static `127.0°C` phantom channels or support per-domain ceilings / sensor allowlist/denylist.

#### 11. `THERM-P2-03` — Build Reproducibility Gap: 6 of 9 SquashFS Binaries Untracked in Git
- **Where:** `boot-custom/bake-custom-os-layer.sh:50-56`, `git ls-files boot-custom/bin/`
- **Proof:** Only `ce-installer`, `ce-market`, `ce-ota` are git-tracked; `ce-thermald`, `ce-comms`, `ce-datacenter-cell`, `ce-gpu-fabric`, `ce-wayland-shell`, `cell-registry` are untracked in `boot-custom/bin/linux-x86_64/`, and `boot-custom/out/` is gitignored. A clean checkout of `6e4f045` immediately fails `./boot-custom/bake-custom-os-layer.sh`.
- **Fix:** Either track/LFS/artifact-fetch the binaries consistently or provide a single reproducible build script invoked by `bake-custom-os-layer.sh`.

#### 12. `THERM-P2-04` — HTTP Single-Thread Stall, 14× Wakeup Budget Violation & Missing `#systems` / `cell-registry` Integration
- **Where:** `boot-custom/thermal/src/main.rs:3,637,974-996,1082-1088`, `boot-custom/thermal/.cell/CELL.md:12`, `boot-custom/zero-touch/ce-crash-report.sh:16`
- **Defects:**
  - Header claims `<500 KB static binary, <=1 wakeup/sec`, but actual binary is `547,648` bytes (`534.8 KB`) and actual wakeup rate is **14 wakeups/sec** (`100ms` HTTP accept poll = 10/s + `250ms` daemon sleep slices = 4/s), preventing deep laptop C-states.
  - Single-threaded HTTP accept loop handles clients synchronously (a stalled local connection blocks `/api/thermal` for 2s).
  - `CELL.md` claims rate-limited alerts to `#systems`, but `main.rs:637` only writes to stderr, `ce-crash-report.sh:16` still reads raw `thermal_zone0` instead of `/run/ce-os/thermal-state.json`, and `ce://thermal/governor` is never announced into `/run/ce-os/cell-registry/`.

---

### P3 — LOW

#### 13. `THERM-P3-01` — USB-C PD Detection, Fan Control Newline/Fallback, Manifest PIE Label & Test Coverage
- `probe_hardware()` (`main.rs:469`) checks `type == "Mains"` only (missing USB-C PD `"USB"` / `"USB_PD"`), misclassifying USB-C-charged laptops with an unused barrel port as `on_battery = true` (compare `boot-custom/market/src/main.rs:3061` which checks `Mains || USB`).
- `apply_fan_control()` (`main.rs:778`) writes ThinkPad `/proc/acpi/ibm/fan` without trailing `\n` and has no generic `hwmon` `pwm*` fallback for non-ThinkPad laptops.
- `boot-custom/out/ce-os-custom-layer-manifest.json:5` says `"arch": "x86_64-unknown-linux-musl (static-pie)"`, whereas `ce-thermald` (plus `ce-comms`, `ce-datacenter-cell`, `ce-market`, `cell-registry`) are non-PIE static `EXEC` (`ELF 64-bit LSB executable, x86-64, statically linked, stripped`).
- `boot-custom/bake-custom-os-layer.sh:49` stale comment (`# Verify all 5 native Linux binaries exist`, actually 9).
- Unit tests (`7/7` pass) only test pure helper functions; add tests for `ThrottleEnforcer`, HTTP handler (`GET`/`405`/`404`), `probe` non-mutation, `Instant` startup safety, and 15-byte `comm` truncation.

---

## Verification Evidence

```text
# 1. cargo test (boot-custom/thermal)
running 7 tests
test tests::battery_mode_tightens_ceiling_by_4c ... ok
test tests::hysteresis_escalates_immediately_and_cools_with_5c_margin ... ok
test tests::proc_stat_parses_comm_with_spaces_and_parens ... ok
test tests::protected_os_daemons_are_never_throttlable ... ok
test tests::sensor_loss_fails_closed_after_10s ... ok
test tests::toml_ceiling_clamps_to_safe_bounds ... ok
test tests::atomic_write_and_json_snapshot_valid ... ok
test result: ok. 7 passed; 0 failed; 0 ignored; finished in 0.01s

# 2. Static x86_64 ELF + SquashFS SHA-256 verification
zzzzzzz-ce-os-custom.squashfs: OK
ce-thermald: ELF 64-bit LSB executable, x86-64, version 1 (SYSV), statically linked, stripped
PT_INTERP / PT_DYNAMIC: NONE (pure static)
All 9/9 binaries in boot-custom/bin/linux-x86_64/ byte-match usr/local/bin/* in squashfs:
  ce-wayland-shell   2354152 bytes  MATCH (fabdea96914a)
  ce-installer       1590136 bytes  MATCH (66c522c317f1)
  ce-ota             1135424 bytes  MATCH (4e0c242fed78)
  ce-gpu-fabric      1566640 bytes  MATCH (0c816d4342ca)
  ce-market          2769312 bytes  MATCH (420d98242204)
  ce-comms           4501000 bytes  MATCH (c3f68716fd90)
  cell-registry      2401664 bytes  MATCH (fc3e60c0e483)
  ce-datacenter-cell 1238192 bytes  MATCH (5308db631876)
  ce-thermald         547648 bytes  MATCH (673204ae2b0b)
etc/systemd/system/ce-thermald.service in squashfs matches boot-custom/thermal/ce-thermald.service (172e3c3aaf71)

# 3. Live Cloud VM probe (foreman-ops-1, Hetzner KVM)
systemd-detect-virt => kvm
/sys/class/hwmon => empty; /sys/class/thermal => cooling_device0..15 only (0 thermal_zone*)
cargo run -- probe => {"level":"normal","max_temp_c":null,"admit_compute":true,"sensor_count":0,...}
```

## Minimum Fix Checklist for R2 PASS (>= 92/100)

1. Fix `last_write` `Instant` subtraction panic (`Option<Instant>`) — **`THERM-P0-01`**.
2. Wire `/run/ce-os/thermal-state.json` `admit_compute` (+ freshness check) into `ce-datacenter-cell`, `ce-gpu-fabric`, and `ce-market` with unit tests — **`THERM-P0-02`**.
3. Add virtualization detection & cloud-VM passthrough vs bare-metal fail-closed (including `probe`) — **`THERM-P0-03`**.
4. Scope `SIGSTOP` to governed compute/build cgroups (remove unscoped `"node"`/`"xz"`/`"zstd"`), persist & startup-thaw `frozen_pids` to `/run/ce-os/thermal-frozen.json`, prune dead PIDs, and close `kill()` TOCTOU — **`THERM-P0-04`**.
5. Add bounded `nvidia-smi` GPU temp/power-limit support (and AMD `power1_cap`), assign compute/build units to `Slice=ce-{compute,build,agent}.slice` + multiply `cpu.max` by CPU count, stop `probe`/`--dry-run` from writing daemon state files + use unique `.tmp` names, fix `intel_pstate` governor/boot-turbo overwrite + systemd `shutdown.target` — **`THERM-P1-01..04`**.
6. Fix 15-byte `TASK_COMM_LEN` matching, `temp*_fault`/phantom-127°C filtering, wakeup rate (`<=1/s` via blocking/poll), and `USB` PD detection — **`THERM-P2-01..04`**, **`THERM-P3-01`**.
