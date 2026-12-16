// [neon] ce-vgpu-v1 Framed Binary/JSON Wire Protocol over TCP / ce-scale
// author: neon
//
// Frame format:
//   [0..4]  Magic bytes: b"CEVG"
//   [4]     Protocol version: 0x01
//   [5..9]  Big-endian u32 payload length (max 16 MiB)
//   [9..]   UTF-8 JSON serialized WireRequest / WireResponse

use crate::cap::SignedCapability;
use crate::driver::{GpuDevice, GpuVendor};
use crate::isolation::{CgroupV2LeasePlan, EbpfSteerSessionPlan};
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

pub const FRAME_MAGIC: [u8; 4] = *b"CEVG";
pub const FRAME_VERSION: u8 = 1;
pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlacementFilter {
    pub vendor: Option<GpuVendor>,
    pub min_vram_mb: Option<u64>,
    pub require_p2p: bool,
    pub require_nvdriver: bool,
    pub require_rocm: bool,
    pub max_rtt_ms: Option<u64>,
    pub backend: Option<String>,
    pub preferred_node_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VirtualGpuEntry {
    pub vgpu_id: String,
    pub owner_node_id: String,
    pub endpoint_addr: String,
    pub is_local: bool,
    pub measured_rtt_ms: u64,
    pub vram_reserved_mb: u64,
    pub vram_available_mb: u64,
    pub device: GpuDevice,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListDevicesResponse {
    pub protocol: String,
    pub responder_node_id: String,
    pub devices: Vec<VirtualGpuEntry>,
    pub author: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AcquireLeaseRequest {
    pub capability: SignedCapability,
    pub filter: PlacementFilter,
    pub requested_vram_mb: u64,
    pub duration_secs: u64,
    pub tenant_id: String,
    /// Optional explicit vgpu_id (e.g. "vgpu0") or local_id.
    pub target_device_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuLease {
    pub lease_id: String,
    pub vgpu_id: String,
    pub local_device_id: String,
    pub owner_node_id: String,
    pub owner_endpoint: String,
    pub tenant_id: String,
    pub cap_token_id: String,
    pub vendor: GpuVendor,
    pub reserved_vram_mb: u64,
    pub acquired_at_unix: u64,
    pub expires_at_unix: u64,
    pub cgroup_plan: CgroupV2LeasePlan,
    pub ebpf_plan: EbpfSteerSessionPlan,
    pub author: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchKernelRequest {
    pub capability: SignedCapability,
    pub lease_id: String,
    pub command: String,
    pub args: Vec<String>,
    pub stdin_utf8: Option<String>,
    pub backend: Option<String>,
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchReceipt {
    pub dispatch_id: String,
    pub lease_id: String,
    pub executed_on_node: String,
    pub local_device_id: String,
    pub driver_kind: String,
    pub workload_sha256: String,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub elapsed_ms: u64,
    pub cgroup_slice: String,
    pub receipt_sha256: String,
    pub author: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseLeaseRequest {
    pub lease_id: String,
    pub capability: Option<SignedCapability>,
}

/// [neon][RT-15] Request to snapshot an active shard's KV-cache / model layer state prior to or during GameGuard preemption.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointShardRequest {
    pub capability: SignedCapability,
    pub lease_id: String,
    pub shard_id: String,
    pub model_id: String,
    pub layer_start: u32,
    pub layer_end: u32,
    pub token_offset: u64,
    /// Optional hex-encoded KV-cache / activation state payload to attest & store.
    #[serde(default)]
    pub kv_state_hex: String,
    /// If true, immediately SIGKILL any in-flight kernels on `lease_id` and release the lease after checkpointing.
    #[serde(default)]
    pub preempt_on_checkpoint: bool,
}

/// [neon][RT-15] Cryptographically committed shard checkpoint token for lossless failover to a standby GPU peer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShardCheckpoint {
    pub checkpoint_id: String,
    pub lease_id: String,
    pub shard_id: String,
    pub model_id: String,
    pub source_node_id: String,
    pub source_endpoint: String,
    pub layer_start: u32,
    pub layer_end: u32,
    pub token_offset: u64,
    pub kv_state_sha256: String,
    pub kv_state_bytes: usize,
    pub created_at_unix: u64,
    pub checkpoint_token: String,
    #[serde(default)]
    pub preempted_pids: Vec<u32>,
    pub author: String,
}

/// [neon][RT-15] Request to migrate/reroute a checkpointed shard onto a standby GPU peer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RerouteShardRequest {
    pub capability: SignedCapability,
    pub checkpoint: ShardCheckpoint,
    /// Standby GPU peer endpoint (`host:port`). If None, restores directly onto the receiving daemon.
    #[serde(default)]
    pub target_peer_addr: Option<String>,
    pub requested_vram_mb: u64,
    pub duration_secs: u64,
    pub tenant_id: String,
    #[serde(default)]
    pub filter: PlacementFilter,
    /// Optional hex-encoded KV-cache payload (verified against `checkpoint.kv_state_sha256`).
    #[serde(default)]
    pub kv_state_hex: String,
}

/// [neon][RT-15] Receipt confirming a preempted shard was checkpointed and rerouted to a standby GPU peer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShardRerouteReceipt {
    pub checkpoint_id: String,
    pub shard_id: String,
    pub from_node_id: String,
    pub to_node_id: String,
    pub to_endpoint: String,
    pub new_lease: GpuLease,
    pub kv_state_verified: bool,
    pub resumed_token_offset: u64,
    pub reroute_latency_ms: u64,
    pub author: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnerCeilingStatus {
    pub ac_power_only: bool,
    pub on_battery: bool,
    pub max_vram_utilization_pct: u8,
    pub max_temp_celsius: Option<u32>,
    pub max_lease_duration_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub protocol: String,
    pub node_id: String,
    pub bind_addr: String,
    pub local_device_count: usize,
    pub peer_count: usize,
    pub active_lease_count: usize,
    pub trusted_issuer_count: usize,
    pub owner_ceiling: OwnerCeilingStatus,
    pub author: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum WireRequest {
    ListDevices { include_peers: bool },
    AcquireLease(AcquireLeaseRequest),
    DispatchKernel(DispatchKernelRequest),
    ReleaseLease(ReleaseLeaseRequest),
    CheckpointShard(CheckpointShardRequest),
    RerouteShard(RerouteShardRequest),
    Status,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum WireResponse {
    Devices(ListDevicesResponse),
    LeaseGranted(GpuLease),
    DispatchResult(DispatchReceipt),
    LeaseReleased {
        lease_id: String,
        released: bool,
        #[serde(default)]
        preempted_pids: Vec<u32>,
    },
    ShardCheckpointed(ShardCheckpoint),
    ShardRerouted(ShardRerouteReceipt),
    StatusReport(DaemonStatus),
    Error { code: String, message: String },
}

pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, msg: &T) -> io::Result<()> {
    let payload = serde_json::to_vec(msg)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    if payload.len() > MAX_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "ce-vgpu-v1 frame exceeds MAX_FRAME_LEN",
        ));
    }
    let mut header = [0u8; 9];
    header[0..4].copy_from_slice(&FRAME_MAGIC);
    header[4] = FRAME_VERSION;
    header[5..9].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    writer.write_all(&header)?;
    writer.write_all(&payload)?;
    writer.flush()
}

pub fn read_frame<R: Read, T: for<'de> Deserialize<'de>>(reader: &mut R) -> io::Result<T> {
    let mut header = [0u8; 9];
    reader.read_exact(&mut header)?;
    if header[0..4] != FRAME_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid ce-vgpu-v1 magic",
        ));
    }
    if header[4] != FRAME_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported ce-vgpu-v1 version {}", header[4]),
        ));
    }
    let len = u32::from_be_bytes([header[5], header[6], header[7], header[8]]) as usize;
    if len > MAX_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("ce-vgpu-v1 payload length {len} exceeds max {MAX_FRAME_LEN}"),
        ));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    serde_json::from_slice(&buf)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}

/// Real TCP client for `ce-vgpu-v1` that measures actual network round-trip time.
pub struct RpcClient {
    pub timeout: Duration,
}

impl Default for RpcClient {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(15),
        }
    }
}

impl RpcClient {
    pub fn call(&self, addr: &str, req: &WireRequest) -> io::Result<(WireResponse, u64)> {
        let start = Instant::now();
        let mut stream = TcpStream::connect(addr)?;
        stream.set_read_timeout(Some(self.timeout))?;
        stream.set_write_timeout(Some(self.timeout))?;
        write_frame(&mut stream, req)?;
        let resp: WireResponse = read_frame(&mut stream)?;
        let rtt_ms = start.elapsed().as_millis() as u64;
        Ok((resp, rtt_ms))
    }
}
