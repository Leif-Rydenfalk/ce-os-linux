// [neon] Kernel Control Layer: Linux cgroups v2 per-lease isolation + eBPF ce_net_steer session plan
// author: neon
//
// Generates real Linux cgroups v2 systemd/cgroupfs configurations (memory.max, cpu.max,
// pids.max, strict DRM/KFD/nvidia DeviceAllow allowlists) and eBPF map update commands
// for ce_net_steer.o per capability-gated GPU lease.

use crate::cap::cap_session_bpf_key;
use crate::driver::GpuDevice;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CgroupV2LeasePlan {
    pub lease_id: String,
    pub slice_name: String,
    pub cgroup_path: String,
    pub memory_max_bytes: u64,
    pub cpu_max: String,
    pub pids_max: u32,
    pub io_weight: u16,
    pub allowed_device_nodes: Vec<String>,
    pub systemd_dropin: String,
    pub shell_apply_script: String,
    pub author: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EbpfSteerSessionPlan {
    pub lease_id: String,
    pub cap_token_id: String,
    pub bpf_session_key_hex: String,
    pub dscp_class: u8,
    pub target_port: u16,
    pub expires_at_unix: u64,
    pub bpftool_map_update_cmd: String,
    pub author: String,
}

/// Generates a real Linux cgroups v2 + systemd slice isolation manifest scoped strictly
/// to the leased GPU's DRM/KFD/NVIDIA device nodes.
pub fn generate_cgroup_v2_plan(
    lease_id: &str,
    device: &GpuDevice,
    memory_max_mb: u64,
    cpu_quota_pct: u32,
    pids_max: u32,
) -> CgroupV2LeasePlan {
    let safe_id: String = lease_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let slice_name = format!("ce-gpu-lease-{safe_id}.slice");
    let cgroup_path = format!("/sys/fs/cgroup/ce-cells.slice/{slice_name}");
    let memory_max_bytes = memory_max_mb.saturating_mul(1024 * 1024);
    let quota_us = (cpu_quota_pct.max(10) as u64) * 1000; // per 100ms period
    let cpu_max = format!("{quota_us} 100000");

    let mut allowed_nodes = device.device_nodes.clone();
    if let Some(rn) = &device.render_node {
        if !allowed_nodes.contains(rn) && rn.starts_with('/') {
            allowed_nodes.push(rn.clone());
        }
    }
    allowed_nodes.retain(|n| n.starts_with('/'));

    let mut device_allow_lines = String::new();
    for node in &allowed_nodes {
        device_allow_lines.push_str(&format!("DeviceAllow={node} rw\n"));
    }

    let systemd_dropin = format!(
        "# [neon] Auto-generated ce-gpu-fabric cgroups v2 lease isolation\n\
         # author: neon\n\
         [Slice]\n\
         Description=ce-os GPU Fabric Lease {lease_id} ({model})\n\
         MemoryMax={memory_max_bytes}\n\
         CPUQuota={cpu_quota_pct}%\n\
         TasksMax={pids_max}\n\
         IOWeight=100\n\
         DevicePolicy=closed\n\
         {device_allow_lines}",
        model = device.model
    );

    let shell_apply_script = format!(
        "#!/usr/bin/env sh\n\
         # [neon] Direct cgroupfs v2 lease provisioning (author: neon)\n\
         set -eu\n\
         mkdir -p \"{cgroup_path}\"\n\
         printf '%s\\n' \"{memory_max_bytes}\" > \"{cgroup_path}/memory.max\"\n\
         printf '%s\\n' \"{cpu_max}\" > \"{cgroup_path}/cpu.max\"\n\
         printf '%s\\n' \"{pids_max}\" > \"{cgroup_path}/pids.max\"\n"
    );

    CgroupV2LeasePlan {
        lease_id: lease_id.to_string(),
        slice_name,
        cgroup_path,
        memory_max_bytes,
        cpu_max,
        pids_max,
        io_weight: 100,
        allowed_device_nodes: allowed_nodes,
        systemd_dropin,
        shell_apply_script,
        author: crate::AUTHOR.to_string(),
    }
}

/// Generates the eBPF map entry binding a verified ce-cap session into `ce_net_steer.o`.
pub fn generate_ebpf_steer_plan(
    lease_id: &str,
    cap_token_id: &str,
    target_port: u16,
    expires_at_unix: u64,
) -> EbpfSteerSessionPlan {
    let key = cap_session_bpf_key(cap_token_id);
    let key_bytes = key.to_ne_bytes();
    let key_bpftool = key_bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ");

    // DSCP EF = 46 (0x2e) for low-latency GPU work dispatch over ce-scale
    let dscp_class: u8 = 46;
    let port_bytes = target_port.to_ne_bytes();
    let exp_ns = expires_at_unix.saturating_mul(1_000_000_000).to_ne_bytes();
    let mut val_bytes = Vec::with_capacity(16);
    val_bytes.push(dscp_class); // dscp
    val_bytes.push(1); // allow_dispatch = 1
    val_bytes.extend_from_slice(&port_bytes); // target_port
    val_bytes.extend_from_slice(&[0, 0, 0, 0]); // peer_ipv4 (wildcard)
    val_bytes.extend_from_slice(&exp_ns); // expires_ns
    let val_bpftool = val_bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ");

    let bpftool_map_update_cmd = format!(
        "bpftool map update pinned /sys/fs/bpf/ce_gpu_fabric/ce_cap_sessions key hex {key_bpftool} value hex {val_bpftool}"
    );

    EbpfSteerSessionPlan {
        lease_id: lease_id.to_string(),
        cap_token_id: cap_token_id.to_string(),
        bpf_session_key_hex: format!("{key:016x}"),
        dscp_class,
        target_port,
        expires_at_unix,
        bpftool_map_update_cmd,
        author: crate::AUTHOR.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::{ComputeArch, DriverKind, GpuVendor, HardwareCapabilities, NvidiaArch};

    #[test]
    fn test_cgroup_v2_and_ebpf_plan_generation() {
        let dev = GpuDevice {
            local_id: "nvidia-0".into(),
            vendor: GpuVendor::Nvidia,
            model: "NVIDIA GeForce GTX 1060 6GB".into(),
            pci_bus_id: Some("0000:01:00.0".into()),
            pci_vendor_id: Some("0x10de".into()),
            pci_device_id: Some("0x1c03".into()),
            driver_kind: DriverKind::NvdriverRs,
            driver_version: "0.4.0".into(),
            compute_arch: ComputeArch::Nvidia(NvidiaArch::Pascal),
            vram_total_mb: 6144,
            vram_free_mb: 6000,
            render_node: Some("/dev/dri/renderD128".into()),
            device_nodes: vec![
                "/dev/nvidia0".into(),
                "/dev/nvidiactl".into(),
                "/dev/nvidia-uvm".into(),
            ],
            uuid: None,
            temp_celsius: Some(45),
            capabilities: HardwareCapabilities::default(),
            on_battery: false,
            author: "neon".into(),
        };

        let cg = generate_cgroup_v2_plan("lease_abc123", &dev, 4096, 200, 128);
        assert_eq!(cg.author, "neon");
        assert!(cg.systemd_dropin.contains("DevicePolicy=closed"));
        assert!(cg.systemd_dropin.contains("DeviceAllow=/dev/nvidia0 rw"));
        assert!(cg
            .systemd_dropin
            .contains("DeviceAllow=/dev/dri/renderD128 rw"));
        assert_eq!(cg.memory_max_bytes, 4096 * 1024 * 1024);

        let bpf = generate_ebpf_steer_plan("lease_abc123", "cap_1234567890", 7840, 1_900_000_000);
        assert_eq!(bpf.dscp_class, 46);
        assert!(bpf
            .bpftool_map_update_cmd
            .contains("/sys/fs/bpf/ce_gpu_fabric/ce_cap_sessions"));
    }
}
