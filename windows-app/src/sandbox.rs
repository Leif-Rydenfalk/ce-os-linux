//! Safe isolated compute sharing on Windows 10/11:
//!   1. Native Windows Job Objects (Win32 `CreateJobObjectW` + `SetInformationJobObject`
//!      hard CPU rate cap + hard RAM cap + UI/clipboard isolation + `TerminateJobObject`).
//!   2. Docker Desktop isolation (`--network=none` default-deny egress, `--cpus`, `--memory`,
//!      `--read-only`, `--cap-drop=ALL`, `--security-opt=no-new-privileges:true`).
//!   3. WSL2 bounded compute worker (`wsl --terminate` on 1-click stop + `.wslconfig` caps).
//!   4. Smooth live throttle slider (`100%` / `75%` / `50%` / `25%` / `Pause`) + 1-click Stop.
//!
//! Designed so existing Windows 10/11 laptops in Kenya can safely earn M-Pesa payouts
//! without compromising user files, clipboard, UI responsiveness, or outbound network security.

use crate::identity::{now_unix, write_file_atomic};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThrottleLevel {
    Max100,
    High75,
    Balanced50,
    Quiet25,
    Paused0,
}

impl ThrottleLevel {
    pub const ALL: &'static [ThrottleLevel] = &[
        ThrottleLevel::Max100,
        ThrottleLevel::High75,
        ThrottleLevel::Balanced50,
        ThrottleLevel::Quiet25,
        ThrottleLevel::Paused0,
    ];

    pub fn pct(self) -> u32 {
        match self {
            ThrottleLevel::Max100 => 100,
            ThrottleLevel::High75 => 75,
            ThrottleLevel::Balanced50 => 50,
            ThrottleLevel::Quiet25 => 25,
            ThrottleLevel::Paused0 => 0,
        }
    }

    pub fn from_pct(p: u32) -> Self {
        match p {
            0..=12 => ThrottleLevel::Paused0,
            13..=37 => ThrottleLevel::Quiet25,
            38..=62 => ThrottleLevel::Balanced50,
            63..=87 => ThrottleLevel::High75,
            _ => ThrottleLevel::Max100,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ThrottleLevel::Max100 => "100% Max Earn",
            ThrottleLevel::High75 => "75% High",
            ThrottleLevel::Balanced50 => "50% Balanced",
            ThrottleLevel::Quiet25 => "25% Quiet Work",
            ThrottleLevel::Paused0 => "Pause (0%)",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            ThrottleLevel::Max100 => "100%",
            ThrottleLevel::High75 => "75%",
            ThrottleLevel::Balanced50 => "50%",
            ThrottleLevel::Quiet25 => "25%",
            ThrottleLevel::Paused0 => "Pause",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IsolationBackend {
    WindowsJobObject,
    DockerDesktop,
    Wsl2,
}

impl IsolationBackend {
    pub fn label(self) -> &'static str {
        match self {
            IsolationBackend::WindowsJobObject => "Native Windows Job Object",
            IsolationBackend::DockerDesktop => "Docker Desktop (--network=none)",
            IsolationBackend::Wsl2 => "WSL2 Sandboxed Distro",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SandboxCapabilities {
    pub windows_job_objects: bool,
    pub docker_desktop_ready: bool,
    pub wsl2_ready: bool,
    pub recommended: IsolationBackend,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SandboxPolicy {
    pub schema: String,
    pub backend: IsolationBackend,
    pub throttle: ThrottleLevel,
    pub cpu_cap_pct: u32,
    pub cpu_rate_hundredths: u32, // Win32 JOBOBJECT_CPU_RATE_CONTROL_INFORMATION (1..=10000)
    pub ram_cap_mb: u64,
    pub default_deny_egress: bool,
    pub ui_clipboard_isolated: bool,
    pub kill_on_close: bool,
    pub updated_unix: u64,
}

impl SandboxPolicy {
    /// Computes safe hard caps from host RAM & chosen throttle.
    /// Never allocates more than 65% of host RAM so Windows foreground apps remain buttery smooth.
    pub fn compute(backend: IsolationBackend, throttle: ThrottleLevel, host_ram_mb: u64) -> Self {
        let pct = throttle.pct();
        // Even at 100% throttle we reserve 15% CPU headroom for Windows DWM/UI unless paused.
        let effective_cpu_pct = match pct {
            0 => 0,
            25 => 22,
            50 => 45,
            75 => 68,
            _ => 85,
        };
        let cpu_rate_hundredths = (effective_cpu_pct * 100).clamp(0, 10_000);
        let max_shareable_ram = ((host_ram_mb as f64) * 0.65) as u64;
        let ram_cap_mb = if pct == 0 {
            0
        } else {
            ((max_shareable_ram * pct as u64) / 100).max(512)
        };
        Self {
            schema: "ce-os/windows-sandbox@1".into(),
            backend,
            throttle,
            cpu_cap_pct: effective_cpu_pct,
            cpu_rate_hundredths,
            ram_cap_mb,
            default_deny_egress: true,
            ui_clipboard_isolated: true,
            kill_on_close: true,
            updated_unix: now_unix(),
        }
    }

    pub fn save_in(&self, ce_home: &Path) -> Result<(), String> {
        let path = ce_home.join("sandbox").join("policy.json");
        let body = serde_json::to_string_pretty(self)
            .map_err(|e| format!("serialize sandbox policy: {e}"))?
            + "\n";
        write_file_atomic(&path, body.as_bytes(), false)
    }

    pub fn load_in(ce_home: &Path) -> Option<Self> {
        let path = ce_home.join("sandbox").join("policy.json");
        let raw = fs::read_to_string(path).ok()?;
        serde_json::from_str(&raw).ok()
    }
}

/// Builds hardened argv for running a compute image in Docker Desktop with default-deny egress.
pub fn build_docker_sandbox_args(image: &str, policy: &SandboxPolicy, host_cpus: usize) -> Result<Vec<String>, String> {
    if policy.throttle == ThrottleLevel::Paused0 {
        return Err("Compute sharing is paused (0% cap)".into());
    }
    let clean_img = image.trim();
    if clean_img.is_empty()
        || clean_img.starts_with('-')
        || clean_img.bytes().any(|b| b.is_ascii_whitespace() || matches!(b, b';' | b'|' | b'&' | b'$' | b'`'))
    {
        return Err("Invalid container image reference".into());
    }
    let cpus = ((host_cpus.max(1) as f64) * (policy.cpu_cap_pct as f64 / 100.0)).max(0.25);
    let mem_arg = format!("{}m", policy.ram_cap_mb.max(512));
    let mut args = vec![
        "run".to_string(),
        "--rm".to_string(),
        "--label=ce-net.sandbox=compute-worker".to_string(),
        "--read-only".to_string(),
        "--cap-drop=ALL".to_string(),
        "--security-opt=no-new-privileges:true".to_string(),
        "--pids-limit=128".to_string(),
        format!("--cpus={cpus:.2}"),
        format!("--memory={mem_arg}"),
        format!("--memory-swap={mem_arg}"),
    ];
    if policy.default_deny_egress {
        args.push("--network=none".to_string());
    }
    args.push(image.to_string());
    Ok(args)
}

/// Builds a safe, bounded `.wslconfig` block for WSL2 compute isolation.
pub fn render_wslconfig_section(policy: &SandboxPolicy, host_cpus: usize) -> String {
    let procs = (((host_cpus.max(1) as f64) * (policy.cpu_cap_pct as f64 / 100.0)).round() as usize).max(1);
    let mem_mb = policy.ram_cap_mb.max(512);
    format!(
        "[wsl2]\nprocessors={procs}\nmemory={mem_mb}MB\nswap=0\nlocalhostForwarding=false\n"
    )
}

/// Generates a Windows Defender Firewall default-deny outbound command scoped to the worker binary.
pub fn render_default_deny_egress_ps(worker_exe_path: &str) -> String {
    let safe_path = worker_exe_path.replace('\'', "''");
    format!(
        "New-NetFirewallRule -DisplayName 'ce-net Compute Worker Default-Deny Egress' \
         -Direction Outbound -Action Block -Program '{safe_path}' -Profile Any -Enabled True"
    )
}

/// Probes host isolation backends without hanging.
pub fn probe_capabilities() -> SandboxCapabilities {
    let windows_job_objects = cfg!(target_os = "windows");
    let docker_desktop_ready = Command::new("docker")
        .args(["info", "--format", "{{.ServerVersion}}"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    let wsl2_ready = if cfg!(target_os = "windows") {
        Command::new("wsl")
            .arg("--status")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    } else {
        false
    };

    let recommended = if docker_desktop_ready {
        IsolationBackend::DockerDesktop
    } else if windows_job_objects {
        IsolationBackend::WindowsJobObject
    } else if wsl2_ready {
        IsolationBackend::Wsl2
    } else {
        IsolationBackend::WindowsJobObject
    };

    SandboxCapabilities {
        windows_job_objects,
        docker_desktop_ready,
        wsl2_ready,
        recommended,
    }
}

/// Applies throttle caps live across active isolation backend(s) and persists `policy.json`.
pub fn apply_sandbox_policy(
    ce_home: &Path,
    policy: &SandboxPolicy,
    host_cpus: usize,
) -> Result<String, String> {
    policy.save_in(ce_home)?;

    if policy.throttle == ThrottleLevel::Paused0 {
        return stop_all_compute_workers(ce_home);
    }

    let mut notes = Vec::new();

    #[cfg(target_os = "windows")]
    {
        match win_job::apply_global_job_limits(policy) {
            Ok(msg) => notes.push(msg),
            Err(e) => notes.push(format!("Win32 Job Object warning: {e}")),
        }
    }

    // Update any running ce-net Docker Desktop sandbox containers live
    if let Ok(list) = Command::new("docker")
        .args(["ps", "-q", "--filter", "label=ce-net.sandbox=compute-worker"])
        .output()
    {
        if list.status.success() {
            let ids: Vec<String> = String::from_utf8_lossy(&list.stdout)
                .lines()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if !ids.is_empty() {
                let cpus = ((host_cpus.max(1) as f64) * (policy.cpu_cap_pct as f64 / 100.0)).max(0.25);
                let mem = format!("{}m", policy.ram_cap_mb.max(512));
                let mut cmd = Command::new("docker");
                cmd.args(["update", &format!("--cpus={cpus:.2}"), &format!("--memory={mem}"), &format!("--memory-swap={mem}")]);
                for id in &ids {
                    cmd.arg(id);
                }
                let _ = cmd.output();
                notes.push(format!("Updated {} Docker worker(s) to {cpus:.2} CPU / {mem}", ids.len()));
            }
        }
    }

    if notes.is_empty() {
        notes.push(format!(
            "Policy active: {} ({}% CPU hard cap, {} MB RAM cap, default-deny egress)",
            policy.backend.label(),
            policy.cpu_cap_pct,
            policy.ram_cap_mb
        ));
    }
    Ok(notes.join(" · "))
}

/// Immediate 1-click Stop Heavy Task: terminates Win32 Job Object tree, Docker sandbox containers,
/// and WSL2 `ce-net-worker` distro cleanly.
pub fn stop_all_compute_workers(ce_home: &Path) -> Result<String, String> {
    let mut actions = Vec::new();

    #[cfg(target_os = "windows")]
    {
        if win_job::terminate_global_job() {
            actions.push("Terminated Win32 Job Object worker tree".to_string());
        }
    }

    if let Ok(list) = Command::new("docker")
        .args(["ps", "-q", "--filter", "label=ce-net.sandbox=compute-worker"])
        .output()
    {
        if list.status.success() {
            let ids: Vec<String> = String::from_utf8_lossy(&list.stdout)
                .lines()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if !ids.is_empty() {
                let mut cmd = Command::new("docker");
                cmd.arg("kill");
                for id in &ids {
                    cmd.arg(id);
                }
                let _ = cmd.output();
                actions.push(format!("Stopped {} Docker compute worker(s)", ids.len()));
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("wsl").args(["--terminate", "ce-net-worker"]).output();
    }

    // Preserve user's selected isolation backend & host RAM when recording paused policy
    let prev_backend = SandboxPolicy::load_in(ce_home)
        .map(|p| p.backend)
        .unwrap_or(IsolationBackend::WindowsJobObject);
    let (_used_mb, host_ram_mb) = crate::telemetry::sample_memory_mb();
    let paused = SandboxPolicy::compute(prev_backend, ThrottleLevel::Paused0, host_ram_mb);
    let _ = paused.save_in(ce_home);

    if actions.is_empty() {
        Ok("Compute paused (0% cap) — no active sandbox workers running".into())
    } else {
        Ok(actions.join(" · "))
    }
}

#[cfg(target_os = "windows")]
mod win_job {
    use super::SandboxPolicy;
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::Mutex;

    type Handle = *mut c_void;

    const JOB_OBJECT_BASIC_UI_RESTRICTIONS: u32 = 4;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
    const JOB_OBJECT_CPU_RATE_CONTROL_INFORMATION: u32 = 15;

    const JOB_OBJECT_LIMIT_PROCESS_MEMORY: u32 = 0x0000_0100;
    const JOB_OBJECT_LIMIT_JOB_MEMORY: u32 = 0x0000_0200;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    const JOB_OBJECT_CPU_RATE_CONTROL_ENABLE: u32 = 0x0000_0001;
    const JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP: u32 = 0x0000_0004;

    const JOB_OBJECT_UILIMIT_HANDLES: u32 = 0x0000_0001;
    const JOB_OBJECT_UILIMIT_READCLIPBOARD: u32 = 0x0000_0002;
    const JOB_OBJECT_UILIMIT_WRITECLIPBOARD: u32 = 0x0000_0004;
    const JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS: u32 = 0x0000_0008;
    const JOB_OBJECT_UILIMIT_DISPLAYSETTINGS: u32 = 0x0000_0010;
    const JOB_OBJECT_UILIMIT_GLOBALATOMS: u32 = 0x0000_0020;
    const JOB_OBJECT_UILIMIT_DESKTOP: u32 = 0x0000_0040;
    const JOB_OBJECT_UILIMIT_EXITWINDOWS: u32 = 0x0000_0080;

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[repr(C)]
    struct JobObjectCpuRateControlInformation {
        control_flags: u32,
        cpu_rate: u32,
    }

    #[repr(C)]
    struct JobObjectBasicUiRestrictions {
        ui_restrictions_class: u32,
    }

    extern "system" {
        fn CreateJobObjectW(lp_job_attributes: *const c_void, lp_name: *const u16) -> Handle;
        fn SetInformationJobObject(
            h_job: Handle,
            job_object_information_class: u32,
            lp_job_object_information: *const c_void,
            cb_job_object_information_length: u32,
        ) -> i32;
        fn AssignProcessToJobObject(h_job: Handle, h_process: Handle) -> i32;
        fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> Handle;
        fn TerminateJobObject(h_job: Handle, u_exit_code: u32) -> i32;
        fn CloseHandle(h_object: Handle) -> i32;
    }

    struct GlobalJob(usize);
    static GLOBAL_JOB: Mutex<GlobalJob> = Mutex::new(GlobalJob(0));

    fn ensure_job_handle() -> Result<Handle, String> {
        let mut guard = GLOBAL_JOB.lock().unwrap();
        if guard.0 != 0 {
            return Ok(guard.0 as Handle);
        }
        let wide_name: Vec<u16> = "Local\\ce-net-compute-sandbox\0".encode_utf16().collect();
        let h = unsafe { CreateJobObjectW(ptr::null(), wide_name.as_ptr()) };
        if h.is_null() {
            return Err("CreateJobObjectW returned NULL".into());
        }
        guard.0 = h as usize;
        Ok(h)
    }

    pub fn apply_global_job_limits(policy: &SandboxPolicy) -> Result<String, String> {
        let h = ensure_job_handle()?;

        // 1. Hard RAM cap + kill on close
        let ram_bytes = (policy.ram_cap_mb.max(512) as usize).saturating_mul(1024 * 1024);
        let mut ext = JobObjectExtendedLimitInformation::default();
        ext.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_PROCESS_MEMORY
            | JOB_OBJECT_LIMIT_JOB_MEMORY
            | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        ext.process_memory_limit = ram_bytes;
        ext.job_memory_limit = ram_bytes;

        let ok_mem = unsafe {
            SetInformationJobObject(
                h,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                &ext as *const _ as *const c_void,
                std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
            )
        };
        if ok_mem == 0 {
            return Err("SetInformationJobObject(ExtendedLimit) failed".into());
        }

        // 2. Hard CPU rate cap (1..=10000 hundredths of a percent)
        let rate = policy.cpu_rate_hundredths.clamp(100, 10_000);
        let cpu = JobObjectCpuRateControlInformation {
            control_flags: JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
            cpu_rate: rate,
        };
        let ok_cpu = unsafe {
            SetInformationJobObject(
                h,
                JOB_OBJECT_CPU_RATE_CONTROL_INFORMATION,
                &cpu as *const _ as *const c_void,
                std::mem::size_of::<JobObjectCpuRateControlInformation>() as u32,
            )
        };
        if ok_cpu == 0 {
            return Err("SetInformationJobObject(CpuRateControl) failed".into());
        }

        // 3. UI & Clipboard isolation
        let ui = JobObjectBasicUiRestrictions {
            ui_restrictions_class: JOB_OBJECT_UILIMIT_HANDLES
                | JOB_OBJECT_UILIMIT_READCLIPBOARD
                | JOB_OBJECT_UILIMIT_WRITECLIPBOARD
                | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
                | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
                | JOB_OBJECT_UILIMIT_GLOBALATOMS
                | JOB_OBJECT_UILIMIT_DESKTOP
                | JOB_OBJECT_UILIMIT_EXITWINDOWS,
        };
        let ok_ui = unsafe {
            SetInformationJobObject(
                h,
                JOB_OBJECT_BASIC_UI_RESTRICTIONS,
                &ui as *const _ as *const c_void,
                std::mem::size_of::<JobObjectBasicUiRestrictions>() as u32,
            )
        };
        if ok_ui == 0 {
            return Err("SetInformationJobObject(BasicUiRestrictions) failed".into());
        }

        Ok(format!(
            "Win32 Job Object enforced: {}% hard CPU cap, {} MB RAM cap, UI/clipboard locked",
            policy.cpu_cap_pct, policy.ram_cap_mb
        ))
    }

    #[allow(dead_code)]
    pub fn assign_pid_to_global_job(pid: u32) -> Result<(), String> {
        const PROCESS_SET_QUOTA: u32 = 0x0100;
        const PROCESS_TERMINATE: u32 = 0x0001;
        let job = ensure_job_handle()?;
        let proc_h = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid) };
        if proc_h.is_null() {
            return Err(format!("OpenProcess({pid}) failed"));
        }
        let ok = unsafe { AssignProcessToJobObject(job, proc_h) };
        unsafe { CloseHandle(proc_h); }
        if ok == 0 {
            return Err(format!("AssignProcessToJobObject({pid}) failed"));
        }
        Ok(())
    }

    pub fn terminate_global_job() -> bool {
        let mut guard = GLOBAL_JOB.lock().unwrap();
        if guard.0 == 0 {
            return false;
        }
        let h = guard.0 as Handle;
        unsafe {
            let _ = TerminateJobObject(h, 1);
            let _ = CloseHandle(h);
        }
        guard.0 = 0;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttle_and_sandbox_caps_enforce_hard_limits_and_default_deny_egress() {
        assert_eq!(ThrottleLevel::from_pct(100), ThrottleLevel::Max100);
        assert_eq!(ThrottleLevel::from_pct(75), ThrottleLevel::High75);
        assert_eq!(ThrottleLevel::from_pct(50), ThrottleLevel::Balanced50);
        assert_eq!(ThrottleLevel::from_pct(25), ThrottleLevel::Quiet25);
        assert_eq!(ThrottleLevel::from_pct(0), ThrottleLevel::Paused0);

        let p50 = SandboxPolicy::compute(IsolationBackend::DockerDesktop, ThrottleLevel::Balanced50, 16384);
        assert!(p50.default_deny_egress);
        assert!(p50.ui_clipboard_isolated);
        assert!(p50.cpu_cap_pct <= 50 && p50.cpu_cap_pct > 0);
        assert!(p50.ram_cap_mb < 16384);

        let docker_args = build_docker_sandbox_args("ghcr.io/ce-net/worker:latest", &p50, 8).unwrap();
        assert!(docker_args.contains(&"--network=none".to_string()));
        assert!(docker_args.contains(&"--read-only".to_string()));
        assert!(docker_args.contains(&"--cap-drop=ALL".to_string()));
        assert!(docker_args.contains(&"--security-opt=no-new-privileges:true".to_string()));

        // Reject shell injection AND flag injection in image name
        assert!(build_docker_sandbox_args("alpine; rm -rf /", &p50, 8).is_err());
        assert!(build_docker_sandbox_args("--privileged", &p50, 8).is_err());
        assert!(build_docker_sandbox_args("-v/:/host", &p50, 8).is_err());

        // Paused refuses launching compute
        let p0 = SandboxPolicy::compute(IsolationBackend::WindowsJobObject, ThrottleLevel::Paused0, 16384);
        assert!(build_docker_sandbox_args("ghcr.io/ce-net/worker:latest", &p0, 8).is_err());
    }

    #[test]
    fn policy_persists_atomically() {
        let dir = std::env::temp_dir().join(format!("ce-win-sbx-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let pol = SandboxPolicy::compute(IsolationBackend::WindowsJobObject, ThrottleLevel::Quiet25, 8192);
        pol.save_in(&dir).expect("save");
        let loaded = SandboxPolicy::load_in(&dir).expect("load");
        assert_eq!(loaded.throttle, ThrottleLevel::Quiet25);
        assert_eq!(loaded.ram_cap_mb, pol.ram_cap_mb);
        assert!(loaded.default_deny_egress);
        let _ = fs::remove_dir_all(&dir);
    }
}
