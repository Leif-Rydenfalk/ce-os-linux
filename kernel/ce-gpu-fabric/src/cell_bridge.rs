// [neon] 100% Backwards-Compatible .cell (ce-dot/dna@1) + Native Rust ce-wire + ce-mount Bridge
// author: neon
//
// Guarantees that both `.cell` packages (ce-dotcell / ce-cell-runner) and native Rust
// `ce-wire` / `ce-door` cells can discover devices, acquire Ed25519 ce-cap leases,
// dispatch workloads over TCP, release leases, and export ce-mount device topologies.

use crate::protocol::{
    AcquireLeaseRequest, CheckpointShardRequest, DispatchKernelRequest, ListDevicesResponse,
    ReleaseLeaseRequest, RerouteShardRequest, RpcClient, WireRequest, WireResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DotCellInvocation {
    pub op: String,
    #[serde(default)]
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CeWireEnvelope {
    pub api: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CeMountGpuNodeExport {
    pub node_id: String,
    pub endpoint: String,
    pub vgpu_id: String,
    pub local_device_id: String,
    pub vendor: String,
    pub model: String,
    pub driver_kind: String,
    pub vram_total_mb: u64,
    pub vram_available_mb: u64,
    pub render_node: Option<String>,
    pub rtt_ms: u64,
    pub backends: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CeMountInventoryExport {
    pub schema: String,
    pub author: String,
    pub protocol: String,
    pub responder_node_id: String,
    pub devices: Vec<CeMountGpuNodeExport>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestCompatCheck {
    pub dna_json_valid: bool,
    pub cell_toml_valid: bool,
    pub backward_compatible: bool,
    pub cell_id: String,
    pub api_name: String,
    pub op_names: Vec<String>,
    pub author: String,
}

/// Verifies both `.cell/dna.json` and `cell.toml` are present, aligned, and tagged `author: neon`.
pub fn validate_dual_manifests(crate_root: &Path) -> Result<ManifestCompatCheck, String> {
    let dna_path = crate_root.join(".cell/dna.json");
    let toml_path = crate_root.join("cell.toml");

    let dna_raw =
        fs::read_to_string(&dna_path).map_err(|e| format!("read .cell/dna.json: {e}"))?;
    let dna: Value =
        serde_json::from_str(&dna_raw).map_err(|e| format!("parse .cell/dna.json: {e}"))?;

    let toml_raw =
        fs::read_to_string(&toml_path).map_err(|e| format!("read cell.toml: {e}"))?;

    let schema = dna.get("schema").and_then(|v| v.as_str()).unwrap_or("");
    let dna_valid = schema == "ce-dot/dna@1"
        && dna.get("backward_compatible_cell_toml").and_then(|v| v.as_bool()) == Some(true)
        && dna.get("author").and_then(|v| v.as_str()) == Some(crate::AUTHOR);

    let toml_valid = toml_raw.contains("api = \"ce.gpu-fabric\"")
        && toml_raw.contains("author = \"neon\"")
        && toml_raw.contains("gpu.fabric:lease")
        && toml_raw.contains("gpu.fabric:dispatch");

    let cell_id = dna
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let op_names = dna
        .get("ops")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|o| o.get("name").and_then(|n| n.as_str()).map(String::from))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    Ok(ManifestCompatCheck {
        dna_json_valid: dna_valid,
        cell_toml_valid: toml_valid,
        backward_compatible: dna_valid && toml_valid,
        cell_id,
        api_name: "ce.gpu-fabric".to_string(),
        op_names,
        author: crate::AUTHOR.to_string(),
    })
}

/// Converts a `.cell` (`ce-dotcell`) op invocation into a `ce-vgpu-v1` TCP call and returns JSON.
pub fn invoke_dotcell_op(daemon_addr: &str, inv: DotCellInvocation) -> Result<Value, String> {
    let client = RpcClient::default();
    if inv.op == "ExportCeMount" {
        let (resp, _) = client
            .call(daemon_addr, &WireRequest::ListDevices { include_peers: true })
            .map_err(|e| format!("rpc ListDevices: {e}"))?;
        return match resp {
            WireResponse::Devices(list) => {
                let exported = export_cemount_inventory(&list);
                serde_json::to_value(exported).map_err(|e| e.to_string())
            }
            WireResponse::Error { code, message } => Err(format!("{code}: {message}")),
            _ => Err("unexpected response for ExportCeMount".to_string()),
        };
    }

    let wire_req = op_payload_to_wire_request(&inv.op, inv.payload)?;
    let (resp, rtt_ms) = client
        .call(daemon_addr, &wire_req)
        .map_err(|e| format!("ce-vgpu-v1 call failed: {e}"))?;
    Ok(json!({
        "bridge": "ce-dotcell",
        "author": crate::AUTHOR,
        "op": inv.op,
        "rtt_ms": rtt_ms,
        "response": resp,
    }))
}

/// Converts a native Rust `ce-wire` / `ce-door` envelope into a `ce-vgpu-v1` TCP call and returns JSON.
pub fn invoke_cewire_envelope(daemon_addr: &str, env: CeWireEnvelope) -> Result<Value, String> {
    if env.api != "ce.gpu-fabric" {
        return Err(format!("unsupported ce-wire api '{}'", env.api));
    }
    let wire_req = op_payload_to_wire_request(&env.method, env.params)?;
    let client = RpcClient::default();
    let (resp, rtt_ms) = client
        .call(daemon_addr, &wire_req)
        .map_err(|e| format!("ce-vgpu-v1 call failed: {e}"))?;
    Ok(json!({
        "bridge": "ce-wire",
        "api": env.api,
        "method": env.method,
        "author": crate::AUTHOR,
        "rtt_ms": rtt_ms,
        "response": resp,
    }))
}

pub fn op_payload_to_wire_request(op: &str, payload: Value) -> Result<WireRequest, String> {
    match op {
        "ListDevices" => {
            let include_peers = payload
                .get("include_peers")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            Ok(WireRequest::ListDevices { include_peers })
        }
        "AcquireLease" => {
            let req: AcquireLeaseRequest = serde_json::from_value(payload)
                .map_err(|e| format!("invalid AcquireLease payload: {e}"))?;
            Ok(WireRequest::AcquireLease(req))
        }
        "DispatchKernel" => {
            let req: DispatchKernelRequest = serde_json::from_value(payload)
                .map_err(|e| format!("invalid DispatchKernel payload: {e}"))?;
            Ok(WireRequest::DispatchKernel(req))
        }
        "ReleaseLease" => {
            let req: ReleaseLeaseRequest = serde_json::from_value(payload)
                .map_err(|e| format!("invalid ReleaseLease payload: {e}"))?;
            Ok(WireRequest::ReleaseLease(req))
        }
        "CheckpointShard" => {
            let req: CheckpointShardRequest = serde_json::from_value(payload)
                .map_err(|e| format!("invalid CheckpointShard payload: {e}"))?;
            Ok(WireRequest::CheckpointShard(req))
        }
        "RerouteShard" => {
            let req: RerouteShardRequest = serde_json::from_value(payload)
                .map_err(|e| format!("invalid RerouteShard payload: {e}"))?;
            Ok(WireRequest::RerouteShard(req))
        }
        "Status" => Ok(WireRequest::Status),
        other => Err(format!("unknown ce.gpu-fabric op '{other}'")),
    }
}

/// Builds a `ce-mount` compatible JSON inventory of the unified virtual GPU pool.
pub fn export_cemount_inventory(list: &ListDevicesResponse) -> CeMountInventoryExport {
    let devices = list
        .devices
        .iter()
        .map(|entry| CeMountGpuNodeExport {
            node_id: entry.owner_node_id.clone(),
            endpoint: entry.endpoint_addr.clone(),
            vgpu_id: entry.vgpu_id.clone(),
            local_device_id: entry.device.local_id.clone(),
            vendor: entry.device.vendor.as_str().to_string(),
            model: entry.device.model.clone(),
            driver_kind: entry.device.driver_kind.as_str().to_string(),
            vram_total_mb: entry.device.vram_total_mb,
            vram_available_mb: entry.vram_available_mb,
            render_node: entry.device.render_node.clone(),
            rtt_ms: entry.measured_rtt_ms,
            backends: entry.device.capabilities.backends.clone(),
        })
        .collect();

    CeMountInventoryExport {
        schema: "ce-mount/gpu-inventory@1".to_string(),
        author: crate::AUTHOR.to_string(),
        protocol: list.protocol.clone(),
        responder_node_id: list.responder_node_id.clone(),
        devices,
    }
}
