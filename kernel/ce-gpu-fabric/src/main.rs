// [neon] ce-gpu-fabric CLI: probe | daemon | status | keygen | issue-cap | lease | exec | release | export-cemount | cell-call
// author: neon

use ce_gpu_fabric::cap::{
    generate_keypair, issue_capability, signing_key_from_hex, CapAction, CapabilityVerifier,
    SignedCapability,
};
use ce_gpu_fabric::cell_bridge::{export_cemount_inventory, invoke_dotcell_op, DotCellInvocation};
use ce_gpu_fabric::dispatch::{FabricConfig, FabricDaemon, OwnerCeiling};
use ce_gpu_fabric::driver::{probe_local_host, GpuVendor};
use ce_gpu_fabric::protocol::{
    AcquireLeaseRequest, DispatchKernelRequest, ListDevicesResponse, PlacementFilter,
    ReleaseLeaseRequest, RpcClient, VirtualGpuEntry, WireRequest, WireResponse,
};
use std::env;
use std::fs;
use std::process;
use std::thread;
use std::time::Duration;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        print_usage();
        process::exit(1);
    }

    let sub = args[1].as_str();
    let rest = &args[2..];

    let res = match sub {
        "probe" => cmd_probe(rest),
        "daemon" => cmd_daemon(rest),
        "status" => cmd_status(rest),
        "keygen" => cmd_keygen(),
        "issue-cap" => cmd_issue_cap(rest),
        "lease" => cmd_lease(rest),
        "exec" => cmd_exec(rest),
        "release" => cmd_release(rest),
        "export-cemount" => cmd_export_cemount(rest),
        "cell-call" => cmd_cell_call(rest),
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(())
        }
        other => Err(format!("unknown subcommand '{other}'")),
    };

    if let Err(e) = res {
        eprintln!("[neon] ce-gpu-fabric error: {e}");
        process::exit(1);
    }
}

fn print_usage() {
    println!(
        "ce-gpu-fabric {} (author: neon)\n\
         \n\
         USAGE:\n\
         \x20 ce-gpu-fabric probe [--json]\n\
         \x20 ce-gpu-fabric daemon [--bind 127.0.0.1:7840] [--node-id <id>] [--peer <addr>]... [--trusted-pubkey <hex>]... [--ac-only] [--max-temp <C>] [--max-vram-pct <pct>]\n\
         \x20 ce-gpu-fabric status --addr <host:port> [--peers]\n\
         \x20 ce-gpu-fabric keygen\n\
         \x20 ce-gpu-fabric issue-cap --signing-key <hex> --subject <sub > --actions lease,dispatch [--vendor nvidia] [--device *] [--max-vram-mb 4096] [--ttl-secs 300] [--code-sha256 <hex>]\n\
         \x20 ce-gpu-fabric lease --addr <host:port> --cap-file <path> --vram-mb <mb> [--vendor nvidia|amd|apple|cpu] [--duration-secs 60] [--require-nvdriver] [--require-rocm] [--require-p2p] [--backend cuda|hip|vulkan|gguf|metal|compute]\n\
         \x20 ce-gpu-fabric exec --addr <host:port> --cap-file <path> --lease-id <id> --cmd <binary> [--arg <a>]... [--stdin <text>]\n\
         \x20 ce-gpu-fabric release --addr <host:port> --cap-file <path> --lease-id <id>\n\
         \x20 ce-gpu-fabric export-cemount [--addr <host:port>]\n\
         \x20 ce-gpu-fabric cell-call --addr <host:port> --op <OpName> --payload <json>",
        env!("CARGO_PKG_VERSION")
    );
}

fn cmd_probe(args: &[String]) -> Result<(), String> {
    let as_json = args.iter().any(|a| a == "--json");
    let report = probe_local_host();
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "[neon] ce-gpu-fabric probe: host={} os={} arch={} on_battery={}",
            report.hostname, report.os, report.arch, report.on_battery
        );
        for d in &report.devices {
            println!(
                "  - {} | vendor={} | driver={} ({}) | model={} | vram={}/{} MiB | arch={:?} | p2p={} nvdriver={} rocm={} metal={}",
                d.local_id,
                d.vendor.as_str(),
                d.driver_kind.as_str(),
                d.driver_version,
                d.model,
                d.vram_free_mb,
                d.vram_total_mb,
                d.compute_arch,
                d.capabilities.pcie_p2p_unlocked,
                matches!(d.driver_kind, ce_gpu_fabric::driver::DriverKind::NvdriverRs),
                d.capabilities.rocm_kfd,
                d.capabilities.metal_unified_mem,
            );
        }
    }
    Ok(())
}

fn cmd_daemon(args: &[String]) -> Result<(), String> {
    let bind = get_flag(args, "--bind").unwrap_or_else(|| "127.0.0.1:7840".to_string());
    let probe = probe_local_host();
    let node_id = get_flag(args, "--node-id").unwrap_or_else(|| probe.hostname.clone());
    let peers = get_multi_flag(args, "--peer");
    let trusted_pubkeys = get_multi_flag(args, "--trusted-pubkey");
    let ac_only = args.iter().any(|a| a == "--ac-only");
    let max_temp = get_flag(args, "--max-temp").and_then(|v| v.parse::<u32>().ok());
    let max_vram_pct = get_flag(args, "--max-vram-pct")
        .and_then(|v| v.parse::<u8>().ok())
        .unwrap_or(90);

    let cfg = FabricConfig {
        node_id: node_id.clone(),
        advertise_addr: bind.clone(),
        local_devices: probe.devices,
        peers,
        owner_ceiling: OwnerCeiling {
            ac_power_only: ac_only,
            max_vram_utilization_pct: max_vram_pct,
            max_temp_celsius: max_temp.or(Some(85)),
            max_lease_duration_secs: 3600,
        },
        on_battery: probe.on_battery,
        verifier: CapabilityVerifier::new(trusted_pubkeys),
    };

    let daemon = FabricDaemon::start(&bind, cfg).map_err(|e| format!("bind {bind}: {e}"))?;
    println!(
        "[neon] ce-gpu-fabric daemon listening on {} (node_id={}, protocol={})",
        daemon.addr_string(),
        node_id,
        ce_gpu_fabric::PROTOCOL_VERSION
    );

    loop {
        thread::sleep(Duration::from_secs(60));
    }
}

fn cmd_status(args: &[String]) -> Result<(), String> {
    let addr = get_flag(args, "--addr").ok_or("missing --addr")?;
    let include_peers = args.iter().any(|a| a == "--peers");
    let client = RpcClient::default();
    let (status_resp, rtt_ms) = client
        .call(&addr, &WireRequest::Status)
        .map_err(|e| format!("status rpc failed: {e}"))?;
    let (dev_resp, _) = client
        .call(&addr, &WireRequest::ListDevices { include_peers })
        .map_err(|e| format!("list devices rpc failed: {e}"))?;

    let out = serde_json::json!({
        "author": ce_gpu_fabric::AUTHOR,
        "rtt_ms": rtt_ms,
        "status": status_resp,
        "devices": dev_resp,
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn cmd_keygen() -> Result<(), String> {
    let (_sk, kp) = generate_keypair();
    println!(
        "{}",
        serde_json::to_string_pretty(&kp).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn cmd_issue_cap(args: &[String]) -> Result<(), String> {
    let sk_hex = get_flag(args, "--signing-key").ok_or("missing --signing-key")?;
    let subject = get_flag(args, "--subject").unwrap_or_else(|| "cell:anonymous".to_string());
    let actions_raw = get_flag(args, "--actions").unwrap_or_else(|| "lease,dispatch".to_string());
    let actions: Vec<CapAction> = actions_raw
        .split(',')
        .filter_map(CapAction::from_short_name)
        .collect();
    if actions.is_empty() {
        return Err("no valid actions specified".to_string());
    }
    let mut vendors = get_multi_flag(args, "--vendor");
    if vendors.is_empty() {
        vendors.push("*".to_string());
    }
    let mut devices = get_multi_flag(args, "--device");
    if devices.is_empty() {
        devices.push("*".to_string());
    }
    let max_vram_mb = get_flag(args, "--max-vram-mb")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(4096);
    let ttl_secs = get_flag(args, "--ttl-secs")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(300);
    let code_sha256 = get_flag(args, "--code-sha256");

    let sk = signing_key_from_hex(&sk_hex).map_err(|e| e.to_string())?;
    let cap = issue_capability(
        &sk,
        subject,
        actions,
        vendors,
        devices,
        max_vram_mb,
        code_sha256,
        ttl_secs,
    )
    .map_err(|e| e.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&cap).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn cmd_lease(args: &[String]) -> Result<(), String> {
    let addr = get_flag(args, "--addr").ok_or("missing --addr")?;
    let cap_file = get_flag(args, "--cap-file").ok_or("missing --cap-file")?;
    let vram_mb = get_flag(args, "--vram-mb")
        .and_then(|v| v.parse::<u64>().ok())
        .ok_or("missing or invalid --vram-mb")?;
    let duration_secs = get_flag(args, "--duration-secs")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(60);
    let vendor = get_flag(args, "--vendor").and_then(|s| GpuVendor::from_str_opt(&s));
    let tenant_id = get_flag(args, "--tenant").unwrap_or_else(|| "cell:cli".to_string());

    let cap_raw = fs::read_to_string(&cap_file).map_err(|e| format!("read cap-file: {e}"))?;
    let capability: SignedCapability =
        serde_json::from_str(&cap_raw).map_err(|e| format!("parse cap json: {e}"))?;

    let req = AcquireLeaseRequest {
        capability,
        filter: PlacementFilter {
            vendor,
            min_vram_mb: Some(vram_mb),
            require_p2p: args.iter().any(|a| a == "--require-p2p"),
            require_nvdriver: args.iter().any(|a| a == "--require-nvdriver"),
            require_rocm: args.iter().any(|a| a == "--require-rocm"),
            max_rtt_ms: get_flag(args, "--max-rtt-ms").and_then(|v| v.parse::<u64>().ok()),
            backend: get_flag(args, "--backend"),
            preferred_node_id: get_flag(args, "--node"),
        },
        requested_vram_mb: vram_mb,
        duration_secs,
        tenant_id,
        target_device_id: get_flag(args, "--device"),
    };

    let client = RpcClient::default();
    let (resp, _) = client
        .call(&addr, &WireRequest::AcquireLease(req))
        .map_err(|e| format!("lease rpc failed: {e}"))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&resp).map_err(|e| e.to_string())?
    );
    if matches!(resp, WireResponse::Error { .. }) {
        return Err("lease rejected".to_string());
    }
    Ok(())
}

fn cmd_exec(args: &[String]) -> Result<(), String> {
    let addr = get_flag(args, "--addr").ok_or("missing --addr")?;
    let cap_file = get_flag(args, "--cap-file").ok_or("missing --cap-file")?;
    let lease_id = get_flag(args, "--lease-id").ok_or("missing --lease-id")?;
    let command = get_flag(args, "--cmd").ok_or("missing --cmd")?;
    let cmd_args = get_multi_flag(args, "--arg");
    let stdin_utf8 = get_flag(args, "--stdin");

    let cap_raw = fs::read_to_string(&cap_file).map_err(|e| format!("read cap-file: {e}"))?;
    let capability: SignedCapability =
        serde_json::from_str(&cap_raw).map_err(|e| format!("parse cap json: {e}"))?;

    let req = DispatchKernelRequest {
        capability,
        lease_id,
        command,
        args: cmd_args,
        stdin_utf8,
        backend: get_flag(args, "--backend"),
        timeout_secs: get_flag(args, "--timeout-secs").and_then(|v| v.parse::<u64>().ok()),
    };

    let client = RpcClient::default();
    let (resp, _) = client
        .call(&addr, &WireRequest::DispatchKernel(req))
        .map_err(|e| format!("dispatch rpc failed: {e}"))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&resp).map_err(|e| e.to_string())?
    );
    if matches!(resp, WireResponse::Error { .. }) {
        return Err("dispatch rejected".to_string());
    }
    Ok(())
}

fn cmd_release(args: &[String]) -> Result<(), String> {
    let addr = get_flag(args, "--addr").ok_or("missing --addr")?;
    let lease_id = get_flag(args, "--lease-id").ok_or("missing --lease-id")?;
    let cap_file = get_flag(args, "--cap-file")
        .ok_or("missing --cap-file (ReleaseLease requires a valid Ed25519 ce-cap token)")?;
    let cap_raw = fs::read_to_string(&cap_file).map_err(|e| format!("read cap-file: {e}"))?;
    let capability: SignedCapability =
        serde_json::from_str(&cap_raw).map_err(|e| format!("parse cap json: {e}"))?;
    let client = RpcClient::default();
    let (resp, _) = client
        .call(
            &addr,
            &WireRequest::ReleaseLease(ReleaseLeaseRequest {
                lease_id,
                capability: Some(capability),
            }),
        )
        .map_err(|e| format!("release rpc failed: {e}"))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&resp).map_err(|e| e.to_string())?
    );
    if matches!(resp, WireResponse::Error { .. }) {
        return Err("release rejected".to_string());
    }
    Ok(())
}

fn cmd_export_cemount(args: &[String]) -> Result<(), String> {
    let list = if let Some(addr) = get_flag(args, "--addr") {
        let client = RpcClient::default();
        let (resp, _) = client
            .call(&addr, &WireRequest::ListDevices { include_peers: true })
            .map_err(|e| format!("rpc ListDevices: {e}"))?;
        match resp {
            WireResponse::Devices(d) => d,
            WireResponse::Error { code, message } => return Err(format!("{code}: {message}")),
            _ => return Err("unexpected response".to_string()),
        }
    } else {
        let report = probe_local_host();
        let devices = report
            .devices
            .into_iter()
            .enumerate()
            .map(|(i, d)| VirtualGpuEntry {
                vgpu_id: format!("vgpu{i}"),
                owner_node_id: report.hostname.clone(),
                endpoint_addr: format!("127.0.0.1:{}", ce_gpu_fabric::DEFAULT_PORT),
                is_local: true,
                measured_rtt_ms: 0,
                vram_reserved_mb: 0,
                vram_available_mb: d.vram_free_mb,
                device: d,
            })
            .collect();
        ListDevicesResponse {
            protocol: ce_gpu_fabric::PROTOCOL_VERSION.to_string(),
            responder_node_id: report.hostname,
            devices,
            author: ce_gpu_fabric::AUTHOR.to_string(),
        }
    };

    let exported = export_cemount_inventory(&list);
    println!(
        "{}",
        serde_json::to_string_pretty(&exported).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn cmd_cell_call(args: &[String]) -> Result<(), String> {
    let addr = get_flag(args, "--addr").ok_or("missing --addr")?;
    let op = get_flag(args, "--op").ok_or("missing --op")?;
    let payload_str = get_flag(args, "--payload").unwrap_or_else(|| "{}".to_string());
    let payload: serde_json::Value =
        serde_json::from_str(&payload_str).map_err(|e| format!("invalid --payload json: {e}"))?;
    let out = invoke_dotcell_op(&addr, DotCellInvocation { op, payload })?;
    println!(
        "{}",
        serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn get_flag(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
}

fn get_multi_flag(args: &[String], name: &str) -> Vec<String> {
    args.windows(2)
        .filter(|w| w[0] == name)
        .map(|w| w[1].clone())
        .collect()
}
