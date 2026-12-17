// [neon] Kernel-Level One-Device SSI Virtual GPU Pool & Sovereign Work Dispatcher
// author: neon
//
// Each device runs its own sovereign FabricDaemon (zero central SPOF).
// Aggregates local GPUs + reachable ce-net peers into a single virtual device table
// (vgpu0, vgpu1, ...), enforces Ed25519 ce-cap zero-ambient-trust verification and
// host owner ceilings (battery/AC-only, thermal, VRAM budget, TTL expiry), and
// transparently dispatches capability-gated workloads across local or remote peers.

use crate::cap::{
    compute_workload_sha256, unix_now_secs, CapAction, CapabilityVerifier, VerificationContext,
};
use crate::driver::{DriverKind, GpuDevice, GpuVendor};
use crate::isolation::{generate_cgroup_v2_plan, generate_ebpf_steer_plan};
use crate::protocol::{
    read_frame, write_frame, AcquireLeaseRequest, CheckpointShardRequest, DaemonStatus,
    DispatchKernelRequest, DispatchReceipt, GpuLease, ListDevicesResponse, OwnerCeilingStatus,
    PlacementFilter, ReleaseLeaseRequest, RerouteShardRequest, RpcClient, ShardCheckpoint,
    ShardRerouteReceipt, VirtualGpuEntry, WireRequest, WireResponse,
};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct OwnerCeiling {
    pub ac_power_only: bool,
    pub max_vram_utilization_pct: u8,
    pub max_temp_celsius: Option<u32>,
    pub max_lease_duration_secs: u64,
}

impl Default for OwnerCeiling {
    fn default() -> Self {
        Self {
            ac_power_only: false,
            max_vram_utilization_pct: 90,
            max_temp_celsius: Some(85),
            max_lease_duration_secs: 3600,
        }
    }
}

#[derive(Debug, Clone)]
pub struct FabricConfig {
    pub node_id: String,
    pub advertise_addr: String,
    pub local_devices: Vec<GpuDevice>,
    pub peers: Vec<String>,
    pub owner_ceiling: OwnerCeiling,
    pub on_battery: bool,
    pub verifier: CapabilityVerifier,
}

struct ActiveLease {
    lease: GpuLease,
    owner_subject: String,
    owner_issuer_pk_hex: String,
    owner_token_id: String,
}

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

/// [neon][RT-15] Immediately send POSIX `SIGKILL` (signal 9) to an in-flight kernel child PID.
/// Never sends signals to pid <= 0 or > i32::MAX.
fn sigkill_pid(pid: u32) -> bool {
    #[cfg(unix)]
    {
        if pid == 0 || pid > i32::MAX as u32 {
            return false;
        }
        const SIGKILL: i32 = 9;
        // SAFETY: POSIX `kill(pid, SIGKILL)` with strictly positive child PID tracked by this daemon.
        unsafe { kill(pid as i32, SIGKILL) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn kill_pids(pids: &[u32]) -> Vec<u32> {
    let mut killed = Vec::new();
    for &pid in pids {
        if sigkill_pid(pid) {
            killed.push(pid);
        }
    }
    killed
}

pub struct FabricState {
    pub node_id: String,
    pub advertise_addr: String,
    pub local_devices: Vec<GpuDevice>,
    pub peers: Vec<String>,
    pub owner_ceiling: OwnerCeiling,
    pub on_battery: bool,
    pub verifier: CapabilityVerifier,
    active_leases: HashMap<String, ActiveLease>,
    /// Tracks leases acquired via this coordinator on remote peers: lease_id -> peer_addr
    remote_lease_routes: HashMap<String, String>,
    /// [neon][RT-15] Tracks active in-flight dispatched kernel child PIDs per lease_id for immediate GameGuard preemption.
    active_kernel_pids: HashMap<String, Vec<u32>>,
    /// [neon][RT-15] Tracks leases preempted via ReleaseLease / CheckpointShard so in-flight callers know preemption occurred.
    preempted_leases: HashSet<String>,
    /// [neon][RT-15] Persisted in-memory shard checkpoints (checkpoint_id -> (ShardCheckpoint, kv_state_bytes)).
    checkpoints: HashMap<String, (ShardCheckpoint, Vec<u8>)>,
    seq: AtomicU64,
}

impl FabricState {
    pub fn new(cfg: FabricConfig) -> Self {
        Self {
            node_id: cfg.node_id,
            advertise_addr: cfg.advertise_addr,
            local_devices: cfg.local_devices,
            peers: cfg.peers,
            owner_ceiling: cfg.owner_ceiling,
            on_battery: cfg.on_battery,
            verifier: cfg.verifier,
            active_leases: HashMap::new(),
            remote_lease_routes: HashMap::new(),
            active_kernel_pids: HashMap::new(),
            preempted_leases: HashSet::new(),
            checkpoints: HashMap::new(),
            seq: AtomicU64::new(1),
        }
    }

    pub fn revoke_capability(&mut self, token_id: impl Into<String>) {
        self.verifier.revoke_token(token_id);
    }

    /// Removes all leases whose TTL has expired, immediately reclaiming VRAM and killing any orphaned child kernels.
    pub fn reap_expired_leases(&mut self, now_unix: u64) -> usize {
        let expired_ids: Vec<String> = self
            .active_leases
            .iter()
            .filter(|(_, active)| active.lease.expires_at_unix <= now_unix)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &expired_ids {
            self.active_leases.remove(id);
            if let Some(pids) = self.active_kernel_pids.remove(id) {
                let _ = kill_pids(&pids);
            }
        }
        expired_ids.len()
    }

    /// Immediately SIGKILL any remaining active kernel child processes (called on daemon shutdown).
    pub fn kill_all_active_kernels(&mut self) -> Vec<u32> {
        let all_pids: Vec<u32> = self
            .active_kernel_pids
            .drain()
            .flat_map(|(_, v)| v)
            .collect();
        kill_pids(&all_pids)
    }

    fn local_reserved_vram(&self, local_device_id: &str) -> u64 {
        self.active_leases
            .values()
            .filter(|a| a.lease.local_device_id == local_device_id)
            .map(|a| a.lease.reserved_vram_mb)
            .sum()
    }

    fn effective_vram_ceiling(&self, dev: &GpuDevice) -> u64 {
        let pct = self.owner_ceiling.max_vram_utilization_pct.min(100) as u64;
        (dev.vram_total_mb.saturating_mul(pct)) / 100
    }

    pub fn list_local_entries(&mut self) -> Vec<VirtualGpuEntry> {
        let now = unix_now_secs();
        self.reap_expired_leases(now);
        let mut out = Vec::with_capacity(self.local_devices.len());
        for (i, dev) in self.local_devices.iter().enumerate() {
            let reserved = self.local_reserved_vram(&dev.local_id);
            let ceiling = self.effective_vram_ceiling(dev);
            let available = ceiling.min(dev.vram_free_mb).saturating_sub(reserved);
            out.push(VirtualGpuEntry {
                vgpu_id: format!("vgpu{i}"),
                owner_node_id: self.node_id.clone(),
                endpoint_addr: self.advertise_addr.clone(),
                is_local: true,
                measured_rtt_ms: 0,
                vram_reserved_mb: reserved,
                vram_available_mb: available,
                device: dev.clone(),
            });
        }
        out
    }

    pub fn build_status(&mut self) -> DaemonStatus {
        let now = unix_now_secs();
        self.reap_expired_leases(now);
        DaemonStatus {
            protocol: crate::PROTOCOL_VERSION.to_string(),
            node_id: self.node_id.clone(),
            bind_addr: self.advertise_addr.clone(),
            local_device_count: self.local_devices.len(),
            peer_count: self.peers.len(),
            active_lease_count: self.active_leases.len(),
            trusted_issuer_count: self.verifier.trusted_issuer_count(),
            owner_ceiling: OwnerCeilingStatus {
                ac_power_only: self.owner_ceiling.ac_power_only,
                on_battery: self.on_battery,
                max_vram_utilization_pct: self.owner_ceiling.max_vram_utilization_pct,
                max_temp_celsius: self.owner_ceiling.max_temp_celsius,
                max_lease_duration_secs: self.owner_ceiling.max_lease_duration_secs,
            },
            author: crate::AUTHOR.to_string(),
        }
    }
}

pub fn matches_placement_filter(entry: &VirtualGpuEntry, filter: &PlacementFilter) -> bool {
    if let Some(vendor) = filter.vendor {
        if entry.device.vendor != vendor {
            return false;
        }
    }
    if let Some(min_vram) = filter.min_vram_mb {
        if entry.vram_available_mb < min_vram {
            return false;
        }
    }
    if filter.require_p2p && !entry.device.capabilities.pcie_p2p_unlocked {
        return false;
    }
    if filter.require_nvdriver && entry.device.driver_kind != DriverKind::NvdriverRs {
        return false;
    }
    if filter.require_rocm && !entry.device.capabilities.rocm_kfd {
        return false;
    }
    if let Some(max_rtt) = filter.max_rtt_ms {
        if entry.measured_rtt_ms > max_rtt {
            return false;
        }
    }
    if let Some(backend) = &filter.backend {
        if !entry
            .device
            .capabilities
            .backends
            .iter()
            .any(|b| b.eq_ignore_ascii_case(backend))
        {
            return false;
        }
    }
    if let Some(pref_node) = &filter.preferred_node_id {
        if entry.owner_node_id != *pref_node {
            return false;
        }
    }
    true
}

/// Core sovereign request handler (called by TCP daemon threads AND in-process bridges).
pub fn handle_wire_request(state: &Arc<Mutex<FabricState>>, req: WireRequest) -> WireResponse {
    match req {
        WireRequest::Status => {
            let mut guard = state.lock().unwrap();
            WireResponse::StatusReport(guard.build_status())
        }
        WireRequest::ListDevices { include_peers } => handle_list_devices(state, include_peers),
        WireRequest::AcquireLease(acq) => handle_acquire_lease(state, acq),
        WireRequest::DispatchKernel(disp) => handle_dispatch_kernel(state, disp),
        WireRequest::ReleaseLease(rel) => handle_release_lease(state, rel),
        WireRequest::CheckpointShard(ckpt) => handle_checkpoint_shard(state, ckpt),
        WireRequest::RerouteShard(reroute) => handle_reroute_shard(state, reroute),
    }
}

fn handle_list_devices(state: &Arc<Mutex<FabricState>>, include_peers: bool) -> WireResponse {
    let thermal = crate::thermal_gate::check_local_thermal_admission();
    let (node_id, mut entries, peers) = {
        let mut guard = state.lock().unwrap();
        let mut local = guard.list_local_entries();
        if !thermal.admit_compute {
            for e in &mut local {
                e.vram_available_mb = 0;
                if thermal.battery_conserve_active {
                    e.device.on_battery = true;
                }
            }
        }
        (guard.node_id.clone(), local, guard.peers.clone())
    };

    if include_peers && !peers.is_empty() {
        let client = RpcClient {
            timeout: Duration::from_secs(3),
        };
        for peer_addr in peers {
            if let Ok((WireResponse::Devices(peer_resp), rtt_ms)) =
                client.call(&peer_addr, &WireRequest::ListDevices { include_peers: false })
            {
                for mut remote in peer_resp.devices {
                    remote.is_local = false;
                    remote.endpoint_addr = peer_addr.clone();
                    remote.measured_rtt_ms = rtt_ms;
                    entries.push(remote);
                }
            }
        }
    }

    // Re-index unified Single-System-Image virtual device IDs: vgpu0, vgpu1, ...
    for (idx, entry) in entries.iter_mut().enumerate() {
        entry.vgpu_id = format!("vgpu{idx}");
    }

    WireResponse::Devices(ListDevicesResponse {
        protocol: crate::PROTOCOL_VERSION.to_string(),
        responder_node_id: node_id,
        devices: entries,
        author: crate::AUTHOR.to_string(),
    })
}

fn handle_acquire_lease(state: &Arc<Mutex<FabricState>>, req: AcquireLeaseRequest) -> WireResponse {
    // 1. Gather unified SSI view (local + peers) to select placement
    let pool = match handle_list_devices(state, true) {
        WireResponse::Devices(d) => d.devices,
        other => return other,
    };

    let mut candidates: Vec<VirtualGpuEntry> = pool
        .into_iter()
        .filter(|e| {
            if let Some(target) = &req.target_device_id {
                if e.vgpu_id != *target && e.device.local_id != *target {
                    return false;
                }
            }
            matches_placement_filter(e, &req.filter)
        })
        .collect();

    if candidates.is_empty() {
        return WireResponse::Error {
            code: "NO_MATCHING_GPU".to_string(),
            message: "no GPU in unified ce-net pool satisfies PlacementFilter".to_string(),
        };
    }

    // Deterministic ranking: prefer local (0ms), then lowest RTT, then highest available VRAM
    candidates.sort_by(|a, b| {
        a.measured_rtt_ms
            .cmp(&b.measured_rtt_ms)
            .then_with(|| b.vram_available_mb.cmp(&a.vram_available_mb))
    });

    // Try matching candidates in priority order; if a remote peer is chosen, forward the signed request
    let chosen = candidates[0].clone();
    if !chosen.is_local {
        let mut forwarded = req.clone();
        forwarded.target_device_id = Some(chosen.device.local_id.clone());
        let client = RpcClient::default();
        return match client.call(&chosen.endpoint_addr, &WireRequest::AcquireLease(forwarded)) {
            Ok((WireResponse::LeaseGranted(mut lease), _)) => {
                lease.vgpu_id = chosen.vgpu_id.clone();
                lease.owner_endpoint = chosen.endpoint_addr.clone();
                {
                    let mut guard = state.lock().unwrap();
                    guard
                        .remote_lease_routes
                        .insert(lease.lease_id.clone(), chosen.endpoint_addr.clone());
                }
                WireResponse::LeaseGranted(lease)
            }
            Ok((resp, _)) => resp,
            Err(e) => WireResponse::Error {
                code: "PEER_UNREACHABLE".to_string(),
                message: format!("failed to forward lease to {}: {e}", chosen.endpoint_addr),
            },
        };
    }

    // Local sovereign enforcement (ce-cap + owner ceilings)
    let mut guard = state.lock().unwrap();
    let now = unix_now_secs();
    guard.reap_expired_leases(now);

    let dev = match guard
        .local_devices
        .iter()
        .find(|d| d.local_id == chosen.device.local_id)
        .cloned()
    {
        Some(d) => d,
        None => {
            return WireResponse::Error {
                code: "DEVICE_NOT_FOUND".to_string(),
                message: format!("local device '{}' vanished", chosen.device.local_id),
            };
        }
    };

    // Cryptographic Ed25519 ce-cap verification (zero ambient trust)
    let vctx = VerificationContext {
        required_action: CapAction::Lease,
        target_vendor: Some(dev.vendor.as_str()),
        target_device: Some(&chosen.vgpu_id),
        requested_vram_mb: req.requested_vram_mb,
        workload_sha256: None,
        now_unix: Some(now),
    };
    if let Err(cap_err) = guard.verifier.verify(&req.capability, &vctx) {
        return WireResponse::Error {
            code: "CAP_DENIED".to_string(),
            message: cap_err.to_string(),
        };
    }

    // Host Owner Ceiling 0: Fundamental ce-thermald admission gate (/run/ce-os/thermal-state.json)
    // Enforces Hot/Critical/SensorBlind, BatteryConserve, site power_budget_watts, and 30s staleness.
    let thermal = crate::thermal_gate::check_local_thermal_admission();
    if !thermal.admit_compute {
        let code = if thermal.battery_conserve_active {
            "OWNER_CEILING_BATTERY"
        } else {
            "OWNER_CEILING_THERMAL"
        };
        return WireResponse::Error {
            code: code.to_string(),
            message: format!(
                "ce-thermald blocks GPU lease (level={}, battery_conserve={}): {}",
                thermal.level, thermal.battery_conserve_active, thermal.reason
            ),
        };
    }

    // Host Owner Ceiling 1: Battery / AC-only guard
    if guard.owner_ceiling.ac_power_only && (guard.on_battery || dev.on_battery) {
        return WireResponse::Error {
            code: "OWNER_CEILING_BATTERY".to_string(),
            message: "owner ceiling rejects GPU lease while host is on battery power".to_string(),
        };
    }

    // Host Owner Ceiling 2: Thermal guard
    if let (Some(max_t), Some(cur_t)) = (guard.owner_ceiling.max_temp_celsius, dev.temp_celsius) {
        if cur_t > max_t {
            return WireResponse::Error {
                code: "OWNER_CEILING_THERMAL".to_string(),
                message: format!(
                    "owner ceiling rejects GPU lease: temperature {cur_t}C exceeds limit {max_t}C"
                ),
            };
        }
    }

    // Host Owner Ceiling 3: Duration guard
    if req.duration_secs == 0 || req.duration_secs > guard.owner_ceiling.max_lease_duration_secs {
        return WireResponse::Error {
            code: "OWNER_CEILING_DURATION".to_string(),
            message: format!(
                "requested duration {}s outside owner ceiling 1..={}s",
                req.duration_secs, guard.owner_ceiling.max_lease_duration_secs
            ),
        };
    }

    // Host Owner Ceiling 4: VRAM reservation budget
    let reserved = guard.local_reserved_vram(&dev.local_id);
    let ceiling_mb = guard.effective_vram_ceiling(&dev).min(dev.vram_free_mb);
    if reserved.saturating_add(req.requested_vram_mb) > ceiling_mb {
        return WireResponse::Error {
            code: "OWNER_CEILING_VRAM".to_string(),
            message: format!(
                "VRAM budget exceeded on {}: requested {} MiB + reserved {} MiB > ceiling {} MiB",
                dev.local_id, req.requested_vram_mb, reserved, ceiling_mb
            ),
        };
    }

    let seq = guard.seq.fetch_add(1, Ordering::Relaxed);
    let lease_id = format!("lease_{}_{}_{}", guard.node_id, now, seq);
    let expires_at = now.saturating_add(req.duration_secs);
    let target_port = guard
        .advertise_addr
        .rsplit(':')
        .next()
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(crate::DEFAULT_PORT);

    let cgroup_plan = generate_cgroup_v2_plan(
        &lease_id,
        &dev,
        req.requested_vram_mb.max(256),
        200,
        256,
    );
    let ebpf_plan = generate_ebpf_steer_plan(
        &lease_id,
        &req.capability.claims.token_id,
        target_port,
        expires_at,
    );

    let owner_subject = req.capability.claims.subject.clone();
    let owner_issuer_pk_hex = req
        .capability
        .claims
        .issuer_pubkey_hex
        .trim()
        .to_ascii_lowercase();
    let owner_token_id = req.capability.claims.token_id.clone();

    let lease = GpuLease {
        lease_id: lease_id.clone(),
        vgpu_id: chosen.vgpu_id,
        local_device_id: dev.local_id,
        owner_node_id: guard.node_id.clone(),
        owner_endpoint: guard.advertise_addr.clone(),
        tenant_id: req.tenant_id,
        cap_token_id: req.capability.claims.token_id,
        vendor: dev.vendor,
        reserved_vram_mb: req.requested_vram_mb,
        acquired_at_unix: now,
        expires_at_unix: expires_at,
        cgroup_plan,
        ebpf_plan,
        author: crate::AUTHOR.to_string(),
    };

    guard.active_leases.insert(
        lease_id,
        ActiveLease {
            lease: lease.clone(),
            owner_subject,
            owner_issuer_pk_hex,
            owner_token_id,
        },
    );

    WireResponse::LeaseGranted(lease)
}

fn handle_dispatch_kernel(
    state: &Arc<Mutex<FabricState>>,
    req: DispatchKernelRequest,
) -> WireResponse {
    // Check if lease is hosted on a remote peer and forward transparently
    let remote_peer = {
        let guard = state.lock().unwrap();
        guard.remote_lease_routes.get(&req.lease_id).cloned()
    };
    if let Some(peer_addr) = remote_peer {
        let client = RpcClient {
            timeout: Duration::from_secs(req.timeout_secs.unwrap_or(30) + 5),
        };
        return match client.call(&peer_addr, &WireRequest::DispatchKernel(req)) {
            Ok((resp, _)) => resp,
            Err(e) => WireResponse::Error {
                code: "PEER_DISPATCH_FAILED".to_string(),
                message: format!("failed to dispatch kernel to {peer_addr}: {e}"),
            },
        };
    }

    let stdin_bytes = req
        .stdin_utf8
        .as_deref()
        .unwrap_or("")
        .as_bytes()
        .to_vec();
    let workload_sha256 = compute_workload_sha256(&req.command, &req.args, &stdin_bytes);

    let (lease, dev, node_id, dispatch_seq) = {
        let mut guard = state.lock().unwrap();
        let now = unix_now_secs();
        guard.reap_expired_leases(now);

        let lease = match guard.active_leases.get(&req.lease_id) {
            Some(a) => a.lease.clone(),
            None => {
                return WireResponse::Error {
                    code: "LEASE_NOT_FOUND".to_string(),
                    message: format!("lease '{}' not found or expired", req.lease_id),
                };
            }
        };

        let dev = match guard
            .local_devices
            .iter()
            .find(|d| d.local_id == lease.local_device_id)
            .cloned()
        {
            Some(d) => d,
            None => {
                return WireResponse::Error {
                    code: "DEVICE_NOT_FOUND".to_string(),
                    message: format!("leased device '{}' unavailable", lease.local_device_id),
                };
            }
        };

        // Fail-closed Ed25519 ce-cap verification for DispatchKernel
        let vctx = VerificationContext {
            required_action: CapAction::Dispatch,
            target_vendor: Some(dev.vendor.as_str()),
            target_device: Some(&lease.vgpu_id),
            requested_vram_mb: lease.reserved_vram_mb,
            workload_sha256: Some(&workload_sha256),
            now_unix: Some(now),
        };
        if let Err(cap_err) = guard.verifier.verify(&req.capability, &vctx) {
            return WireResponse::Error {
                code: "CAP_DENIED".to_string(),
                message: cap_err.to_string(),
            };
        }

        let seq = guard.seq.fetch_add(1, Ordering::Relaxed);
        (lease, dev, guard.node_id.clone(), seq)
    };

    if req.command.trim().is_empty() {
        return WireResponse::Error {
            code: "INVALID_WORKLOAD".to_string(),
            message: "dispatch command cannot be empty".to_string(),
        };
    }

    // Execute capability-gated workload with device/cgroup isolation environment
    let start = Instant::now();
    let mut cmd = Command::new(&req.command);
    cmd.args(&req.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("CE_GPU_FABRIC_AUTHOR", crate::AUTHOR)
        .env("CE_GPU_LEASE_ID", &lease.lease_id)
        .env("CE_GPU_NODE_ID", &node_id)
        .env("CE_GPU_VENDOR", dev.vendor.as_str())
        .env("CE_GPU_DRIVER", dev.driver_kind.as_str())
        .env("CE_GPU_DEVICE_ID", &dev.local_id)
        .env("CE_GPU_VRAM_RESERVED_MB", lease.reserved_vram_mb.to_string())
        .env("CE_GPU_CGROUP_SLICE", &lease.cgroup_plan.slice_name)
        .env("CE_GPU_WORKLOAD_SHA256", &workload_sha256);

    if let Some(rn) = &dev.render_node {
        cmd.env("CE_GPU_RENDER_NODE", rn);
    }
    match dev.vendor {
        GpuVendor::Nvidia => {
            let idx = dev.local_id.strip_prefix("nvidia-").unwrap_or("0");
            cmd.env("CUDA_VISIBLE_DEVICES", idx);
            if dev.driver_kind == DriverKind::NvdriverRs {
                cmd.env("CE_NVDRIVER_ACTIVE", "1");
            }
        }
        GpuVendor::Amd => {
            let idx = dev.local_id.strip_prefix("amd-").unwrap_or("0");
            cmd.env("HIP_VISIBLE_DEVICES", idx);
            cmd.env("ROCR_VISIBLE_DEVICES", idx);
        }
        GpuVendor::Apple => {
            cmd.env("CE_METAL_UNIFIED_MEM", "1");
        }
        GpuVendor::Cpu => {
            cmd.env("CE_CPU_FALLBACK", "1");
        }
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return WireResponse::Error {
                code: "EXEC_SPAWN_FAILED".to_string(),
                message: format!("failed to spawn workload '{}': {e}", req.command),
            };
        }
    };

    // [neon][RT-15] Register active child PID under lease_id so GameGuard ReleaseLease / CheckpointShard
    // can immediately SIGKILL in-flight workloads in <100ms. Also guards against TOCTOU if lease was
    // already released while spawning.
    let child_pid = child.id();
    {
        let mut guard = state.lock().unwrap();
        if !guard.active_leases.contains_key(&lease.lease_id) {
            drop(guard);
            let _ = child.kill();
            let _ = child.wait();
            return WireResponse::Error {
                code: "LEASE_PREEMPTED".to_string(),
                message: format!(
                    "lease '{}' was released/preempted before kernel PID {} started",
                    lease.lease_id, child_pid
                ),
            };
        }
        guard
            .active_kernel_pids
            .entry(lease.lease_id.clone())
            .or_default()
            .push(child_pid);
    }

    if !stdin_bytes.is_empty() {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&stdin_bytes);
        }
    }

    let output = match child.wait_with_output() {
        Ok(o) => o,
        Err(e) => {
            let mut guard = state.lock().unwrap();
            if let Some(pids) = guard.active_kernel_pids.get_mut(&lease.lease_id) {
                pids.retain(|&p| p != child_pid);
                if pids.is_empty() {
                    guard.active_kernel_pids.remove(&lease.lease_id);
                }
            }
            return WireResponse::Error {
                code: "EXEC_WAIT_FAILED".to_string(),
                message: format!("workload wait failed: {e}"),
            };
        }
    };

    // Unregister completed/killed child PID
    let was_preempted = {
        let mut guard = state.lock().unwrap();
        if let Some(pids) = guard.active_kernel_pids.get_mut(&lease.lease_id) {
            pids.retain(|&p| p != child_pid);
            if pids.is_empty() {
                guard.active_kernel_pids.remove(&lease.lease_id);
            }
        }
        guard.preempted_leases.contains(&lease.lease_id)
    };

    let elapsed_ms = start.elapsed().as_millis() as u64;
    let exit_code = match output.status.code() {
        Some(c) => c,
        None => {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                output
                    .status
                    .signal()
                    .map(|sig| -sig)
                    .unwrap_or(if was_preempted { -9 } else { -1 })
            }
            #[cfg(not(unix))]
            {
                if was_preempted { -9 } else { -1 }
            }
        }
    };
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let dispatch_id = format!("disp_{}_{}", node_id, dispatch_seq);

    let mut h = Sha256::new();
    h.update(dispatch_id.as_bytes());
    h.update(lease.lease_id.as_bytes());
    h.update(workload_sha256.as_bytes());
    h.update(exit_code.to_be_bytes());
    h.update(stdout.as_bytes());
    h.update(stderr.as_bytes());
    let receipt_sha256 = hex::encode(h.finalize());

    WireResponse::DispatchResult(DispatchReceipt {
        dispatch_id,
        lease_id: lease.lease_id,
        executed_on_node: node_id,
        local_device_id: dev.local_id,
        driver_kind: dev.driver_kind.as_str().to_string(),
        workload_sha256,
        exit_code,
        stdout,
        stderr,
        elapsed_ms,
        cgroup_slice: lease.cgroup_plan.slice_name,
        receipt_sha256,
        author: crate::AUTHOR.to_string(),
    })
}

fn authorize_lease_control(
    guard: &FabricState,
    cap: &crate::cap::SignedCapability,
    active: &ActiveLease,
    now: u64,
    op_name: &str,
) -> Result<(), WireResponse> {
    let vctx = VerificationContext {
        required_action: CapAction::Lease, // Accepts CapAction::Lease OR CapAction::Admin
        target_vendor: Some(active.lease.vendor.as_str()),
        target_device: Some(&active.lease.vgpu_id),
        requested_vram_mb: 0,
        workload_sha256: None,
        now_unix: Some(now),
    };
    if let Err(cap_err) = guard.verifier.verify(cap, &vctx) {
        return Err(WireResponse::Error {
            code: "CAP_DENIED".to_string(),
            message: format!("{op_name} rejected: {cap_err}"),
        });
    }

    let is_admin = cap.claims.actions.contains(&CapAction::Admin);
    if !is_admin {
        let caller_sub = cap.claims.subject.as_str();
        let caller_issuer = cap.claims.issuer_pubkey_hex.trim().to_ascii_lowercase();
        let matches_owner = caller_issuer == active.owner_issuer_pk_hex
            && (caller_sub == active.lease.tenant_id
                || caller_sub == active.owner_subject
                || cap.claims.token_id == active.owner_token_id);
        if !matches_owner {
            return Err(WireResponse::Error {
                code: "CAP_DENIED".to_string(),
                message: format!(
                    "ce-cap denied: subject '{}' is not authorized to {op_name} lease '{}' owned by tenant '{}' (subject '{}')",
                    caller_sub, active.lease.lease_id, active.lease.tenant_id, active.owner_subject
                ),
            });
        }
    }
    Ok(())
}

/// [neon][RT-13 + RT-15] Cryptographically authenticated ReleaseLease with immediate SIGKILL preemption
/// of any in-flight dispatched kernel processes running under `lease_id`.
fn handle_release_lease(state: &Arc<Mutex<FabricState>>, req: ReleaseLeaseRequest) -> WireResponse {
    // RT-13: Fail-closed if capability token is absent!
    let cap = match &req.capability {
        Some(c) => c,
        None => {
            return WireResponse::Error {
                code: "CAP_DENIED".to_string(),
                message: "ReleaseLease requires a valid Ed25519 ce-cap capability token".to_string(),
            };
        }
    };

    // Check if lease is routed to a remote peer (do NOT remove route until remote peer confirms release!)
    let remote_peer = {
        let guard = state.lock().unwrap();
        guard.remote_lease_routes.get(&req.lease_id).cloned()
    };
    if let Some(peer_addr) = remote_peer {
        let client = RpcClient::default();
        return match client.call(&peer_addr, &WireRequest::ReleaseLease(req.clone())) {
            Ok((resp, _)) => {
                if matches!(resp, WireResponse::LeaseReleased { released: true, .. }) {
                    let mut guard = state.lock().unwrap();
                    guard.remote_lease_routes.remove(&req.lease_id);
                }
                resp
            }
            Err(e) => WireResponse::Error {
                code: "PEER_RELEASE_FAILED".to_string(),
                message: format!("failed to release remote lease on {peer_addr}: {e}"),
            },
        };
    }

    let now = unix_now_secs();
    let pids_to_kill: Vec<u32>;
    {
        let mut guard = state.lock().unwrap();
        guard.reap_expired_leases(now);

        let active = match guard.active_leases.get(&req.lease_id) {
            Some(a) => a,
            None => {
                // Still cryptographically verify the capability so unauthenticated callers cannot probe lease IDs.
                let probe_ctx = VerificationContext {
                    required_action: CapAction::Lease,
                    target_vendor: None,
                    target_device: None,
                    requested_vram_mb: 0,
                    workload_sha256: None,
                    now_unix: Some(now),
                };
                if let Err(cap_err) = guard.verifier.verify(cap, &probe_ctx) {
                    return WireResponse::Error {
                        code: "CAP_DENIED".to_string(),
                        message: format!("ReleaseLease rejected: {cap_err}"),
                    };
                }
                return WireResponse::LeaseReleased {
                    lease_id: req.lease_id,
                    released: false,
                    preempted_pids: Vec::new(),
                };
            }
        };

        if let Err(err_resp) = authorize_lease_control(&guard, cap, active, now, "ReleaseLease") {
            return err_resp;
        }

        guard.active_leases.remove(&req.lease_id);
        guard.preempted_leases.insert(req.lease_id.clone());
        pids_to_kill = guard
            .active_kernel_pids
            .remove(&req.lease_id)
            .unwrap_or_default();
    }

    // RT-15: Immediately SIGKILL all in-flight kernel PIDs outside the mutex for sub-millisecond preemption!
    let preempted_pids = kill_pids(&pids_to_kill);

    WireResponse::LeaseReleased {
        lease_id: req.lease_id,
        released: true,
        preempted_pids,
    }
}

fn compute_kv_state_sha256(
    shard_id: &str,
    model_id: &str,
    layer_start: u32,
    layer_end: u32,
    token_offset: u64,
    kv_bytes: &[u8],
) -> String {
    let mut h = Sha256::new();
    h.update(b"ce-gpu-shard-kv-v1\n");
    h.update(shard_id.as_bytes());
    h.update(b"\0");
    h.update(model_id.as_bytes());
    h.update(b"\0");
    h.update(layer_start.to_be_bytes());
    h.update(layer_end.to_be_bytes());
    h.update(token_offset.to_be_bytes());
    h.update(kv_bytes);
    hex::encode(h.finalize())
}

fn compute_checkpoint_token(ckpt: &ShardCheckpoint) -> String {
    let mut h = Sha256::new();
    h.update(b"ce-gpu-shard-checkpoint-v1\n");
    h.update(ckpt.checkpoint_id.as_bytes());
    h.update(b"\0");
    h.update(ckpt.lease_id.as_bytes());
    h.update(b"\0");
    h.update(ckpt.shard_id.as_bytes());
    h.update(b"\0");
    h.update(ckpt.model_id.as_bytes());
    h.update(b"\0");
    h.update(ckpt.source_node_id.as_bytes());
    h.update(b"\0");
    h.update(ckpt.layer_start.to_be_bytes());
    h.update(ckpt.layer_end.to_be_bytes());
    h.update(ckpt.token_offset.to_be_bytes());
    h.update(ckpt.kv_state_sha256.as_bytes());
    h.update(ckpt.created_at_unix.to_be_bytes());
    hex::encode(h.finalize())
}

/// [neon][RT-15] Snapshot an active shard's KV-cache / model layer state and optionally preempt its lease.
fn handle_checkpoint_shard(
    state: &Arc<Mutex<FabricState>>,
    req: CheckpointShardRequest,
) -> WireResponse {
    let remote_peer = {
        let guard = state.lock().unwrap();
        guard.remote_lease_routes.get(&req.lease_id).cloned()
    };
    if let Some(peer_addr) = remote_peer {
        let client = RpcClient::default();
        return match client.call(&peer_addr, &WireRequest::CheckpointShard(req.clone())) {
            Ok((resp, _)) => {
                if req.preempt_on_checkpoint && matches!(resp, WireResponse::ShardCheckpointed(_)) {
                    let mut guard = state.lock().unwrap();
                    guard.remote_lease_routes.remove(&req.lease_id);
                }
                resp
            }
            Err(e) => WireResponse::Error {
                code: "PEER_CHECKPOINT_FAILED".to_string(),
                message: format!("failed to checkpoint remote shard on {peer_addr}: {e}"),
            },
        };
    }

    let kv_bytes = if req.kv_state_hex.trim().is_empty() {
        Vec::new()
    } else {
        match hex::decode(req.kv_state_hex.trim()) {
            Ok(b) => b,
            Err(e) => {
                return WireResponse::Error {
                    code: "INVALID_KV_STATE".to_string(),
                    message: format!("invalid hex in kv_state_hex: {e}"),
                };
            }
        }
    };

    let now = unix_now_secs();
    let pids_to_kill: Vec<u32>;
    let mut checkpoint: ShardCheckpoint;
    {
        let mut guard = state.lock().unwrap();
        guard.reap_expired_leases(now);

        let active = match guard.active_leases.get(&req.lease_id) {
            Some(a) => a,
            None => {
                return WireResponse::Error {
                    code: "LEASE_NOT_FOUND".to_string(),
                    message: format!("lease '{}' not found or expired", req.lease_id),
                };
            }
        };

        if let Err(err_resp) =
            authorize_lease_control(&guard, &req.capability, active, now, "CheckpointShard")
        {
            return err_resp;
        }

        let seq = guard.seq.fetch_add(1, Ordering::Relaxed);
        let checkpoint_id = format!("ckpt_{}_{}_{}", guard.node_id, now, seq);
        let kv_state_sha256 = compute_kv_state_sha256(
            &req.shard_id,
            &req.model_id,
            req.layer_start,
            req.layer_end,
            req.token_offset,
            &kv_bytes,
        );

        checkpoint = ShardCheckpoint {
            checkpoint_id: checkpoint_id.clone(),
            lease_id: req.lease_id.clone(),
            shard_id: req.shard_id,
            model_id: req.model_id,
            source_node_id: guard.node_id.clone(),
            source_endpoint: guard.advertise_addr.clone(),
            layer_start: req.layer_start,
            layer_end: req.layer_end,
            token_offset: req.token_offset,
            kv_state_sha256,
            kv_state_bytes: kv_bytes.len(),
            created_at_unix: now,
            checkpoint_token: String::new(),
            preempted_pids: Vec::new(),
            author: crate::AUTHOR.to_string(),
        };
        checkpoint.checkpoint_token = compute_checkpoint_token(&checkpoint);

        if req.preempt_on_checkpoint {
            guard.active_leases.remove(&req.lease_id);
            guard.preempted_leases.insert(req.lease_id.clone());
            pids_to_kill = guard
                .active_kernel_pids
                .remove(&req.lease_id)
                .unwrap_or_default();
        } else {
            pids_to_kill = Vec::new();
        }

        guard
            .checkpoints
            .insert(checkpoint_id, (checkpoint.clone(), kv_bytes));
    }

    if !pids_to_kill.is_empty() {
        let killed = kill_pids(&pids_to_kill);
        checkpoint.preempted_pids = killed.clone();
        let mut guard = state.lock().unwrap();
        if let Some((stored, _)) = guard.checkpoints.get_mut(&checkpoint.checkpoint_id) {
            stored.preempted_pids = killed;
        }
    }

    WireResponse::ShardCheckpointed(checkpoint)
}

/// [neon][RT-15] Migrate/reroute a checkpointed shard onto a standby GPU peer with cryptographic
/// checkpoint token + KV-cache SHA-256 verification and capability-gated standby lease acquisition.
fn handle_reroute_shard(
    state: &Arc<Mutex<FabricState>>,
    mut req: RerouteShardRequest,
) -> WireResponse {
    let start = Instant::now();

    // 1. Verify checkpoint token commitment integrity (rejects tampered/forged checkpoints)
    let expected_token = compute_checkpoint_token(&req.checkpoint);
    if !req
        .checkpoint
        .checkpoint_token
        .eq_ignore_ascii_case(&expected_token)
    {
        return WireResponse::Error {
            code: "INVALID_CHECKPOINT_TOKEN".to_string(),
            message: "shard checkpoint token integrity check failed".to_string(),
        };
    }

    // 2. Resolve KV-cache payload (from request or locally cached checkpoint) & verify SHA-256
    let kv_bytes = if !req.kv_state_hex.trim().is_empty() {
        match hex::decode(req.kv_state_hex.trim()) {
            Ok(b) => b,
            Err(e) => {
                return WireResponse::Error {
                    code: "INVALID_KV_STATE".to_string(),
                    message: format!("invalid hex in kv_state_hex: {e}"),
                };
            }
        }
    } else {
        let guard = state.lock().unwrap();
        if let Some((_, stored_bytes)) = guard.checkpoints.get(&req.checkpoint.checkpoint_id) {
            stored_bytes.clone()
        } else {
            Vec::new()
        }
    };

    let actual_kv_sha = compute_kv_state_sha256(
        &req.checkpoint.shard_id,
        &req.checkpoint.model_id,
        req.checkpoint.layer_start,
        req.checkpoint.layer_end,
        req.checkpoint.token_offset,
        &kv_bytes,
    );
    if !actual_kv_sha.eq_ignore_ascii_case(&req.checkpoint.kv_state_sha256) {
        return WireResponse::Error {
            code: "KV_STATE_MISMATCH".to_string(),
            message: format!(
                "KV-cache SHA-256 mismatch during shard reroute (expected {}, got {})",
                req.checkpoint.kv_state_sha256, actual_kv_sha
            ),
        };
    }

    // 3. If targeting a standby remote GPU peer, forward the verified checkpoint & KV state over TCP!
    let local_addr = {
        let guard = state.lock().unwrap();
        guard.advertise_addr.clone()
    };
    if let Some(peer_addr) = req.target_peer_addr.clone() {
        if peer_addr != local_addr {
            if req.kv_state_hex.trim().is_empty() && !kv_bytes.is_empty() {
                req.kv_state_hex = hex::encode(&kv_bytes);
            }
            req.target_peer_addr = None;
            let client = RpcClient::default();
            return match client.call(&peer_addr, &WireRequest::RerouteShard(req)) {
                Ok((WireResponse::ShardRerouted(mut receipt), _)) => {
                    {
                        let mut guard = state.lock().unwrap();
                        guard
                            .remote_lease_routes
                            .insert(receipt.new_lease.lease_id.clone(), peer_addr.clone());
                    }
                    receipt.reroute_latency_ms = start.elapsed().as_millis() as u64;
                    WireResponse::ShardRerouted(receipt)
                }
                Ok((resp, _)) => resp,
                Err(e) => WireResponse::Error {
                    code: "PEER_REROUTE_FAILED".to_string(),
                    message: format!("failed to reroute shard to standby peer {peer_addr}: {e}"),
                },
            };
        }
    }

    // 4. Local standby restoration: acquire a real capability-gated GPU lease on this standby node
    let acq_req = AcquireLeaseRequest {
        capability: req.capability,
        filter: req.filter,
        requested_vram_mb: req.requested_vram_mb,
        duration_secs: req.duration_secs,
        tenant_id: req.tenant_id,
        target_device_id: None,
    };
    let new_lease = match handle_acquire_lease(state, acq_req) {
        WireResponse::LeaseGranted(l) => l,
        other => return other,
    };

    let (to_node_id, to_endpoint) = {
        let mut guard = state.lock().unwrap();
        let restored_key = format!("restored:{}", new_lease.lease_id);
        guard
            .checkpoints
            .insert(restored_key, (req.checkpoint.clone(), kv_bytes));
        (guard.node_id.clone(), guard.advertise_addr.clone())
    };

    WireResponse::ShardRerouted(ShardRerouteReceipt {
        checkpoint_id: req.checkpoint.checkpoint_id,
        shard_id: req.checkpoint.shard_id,
        from_node_id: req.checkpoint.source_node_id,
        to_node_id,
        to_endpoint,
        new_lease,
        kv_state_verified: true,
        resumed_token_offset: req.checkpoint.token_offset,
        reroute_latency_ms: start.elapsed().as_millis() as u64,
        author: crate::AUTHOR.to_string(),
    })
}

/// Multi-threaded framed TCP `ce-vgpu-v1` sovereign daemon.
pub struct FabricDaemon {
    pub local_addr: SocketAddr,
    pub state: Arc<Mutex<FabricState>>,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FabricDaemon {
    pub fn start(bind_addr: &str, mut cfg: FabricConfig) -> io::Result<Self> {
        let listener = TcpListener::bind(bind_addr)?;
        let local_addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        if cfg.advertise_addr.is_empty() || cfg.advertise_addr.ends_with(":0") {
            cfg.advertise_addr = local_addr.to_string();
        }
        let state = Arc::new(Mutex::new(FabricState::new(cfg)));
        let shutdown = Arc::new(AtomicBool::new(false));

        let st_clone = Arc::clone(&state);
        let sd_clone = Arc::clone(&shutdown);
        let handle = thread::spawn(move || {
            while !sd_clone.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _peer)) => {
                        let st = Arc::clone(&st_clone);
                        thread::spawn(move || {
                            let _ = handle_client_connection(stream, &st);
                        });
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => {
                        if sd_clone.load(Ordering::Relaxed) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(25));
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            state,
            shutdown,
            handle: Some(handle),
        })
    }

    pub fn addr_string(&self) -> String {
        self.local_addr.to_string()
    }

    pub fn shutdown(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Ok(mut guard) = self.state.lock() {
            let _ = guard.kill_all_active_kernels();
        }
        // Nudge listener if needed
        let _ = TcpStream::connect(self.local_addr);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for FabricDaemon {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn handle_client_connection(
    mut stream: TcpStream,
    state: &Arc<Mutex<FabricState>>,
) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    let req: WireRequest = read_frame(&mut stream)?;
    let resp = handle_wire_request(state, req);
    write_frame(&mut stream, &resp)
}
