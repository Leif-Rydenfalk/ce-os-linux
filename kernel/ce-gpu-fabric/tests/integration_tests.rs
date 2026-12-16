// [neon] Live Loopback Multi-Node Integration Tests for ce-gpu-fabric
// author: neon
//
// Proves over real TCP sockets:
//   1. Multi-vendor SSI virtual GPU pool federation (NVIDIA nvdriver + AMD amdgpu/ROCm + Apple Metal)
//   2. PlacementFilter routing + transparent remote AcquireLease, DispatchKernel & ReleaseLease
//   3. Zero-ambient-trust Ed25519 ce-cap fail-closed enforcement (sig, expiry, revocation, VRAM, code_sha256)
//   4. Host owner-ceiling enforcement (AC-only battery guard, thermal ceiling, VRAM budget, TTL auto-expiry)
//   5. 100% backwards-compatible .cell (ce-dot/dna@1) + native Rust ce-wire + ce-mount JSON bridge

use ce_gpu_fabric::cap::{
    compute_workload_sha256, generate_keypair, issue_capability, sign_claims, unix_now_secs,
    CapAction, CapabilityClaims, CapabilityVerifier,
};
use ce_gpu_fabric::cell_bridge::{
    invoke_cewire_envelope, invoke_dotcell_op, validate_dual_manifests, CeWireEnvelope,
    DotCellInvocation,
};
use ce_gpu_fabric::dispatch::{FabricConfig, FabricDaemon, OwnerCeiling};
use ce_gpu_fabric::driver::{
    ComputeArch, DriverKind, GpuDevice, GpuVendor, HardwareCapabilities, NvidiaArch,
};
use ce_gpu_fabric::protocol::{
    AcquireLeaseRequest, CheckpointShardRequest, DispatchKernelRequest, PlacementFilter,
    ReleaseLeaseRequest, RerouteShardRequest, RpcClient, WireRequest, WireResponse,
};
use serde_json::json;
use std::path::Path;
use std::thread;
use std::time::Duration;

fn nvidia_nvdriver_device() -> GpuDevice {
    GpuDevice {
        local_id: "nvidia-0".into(),
        vendor: GpuVendor::Nvidia,
        model: "NVIDIA GeForce GTX 1060 6GB (nvdriver)".into(),
        pci_bus_id: Some("0000:01:00.0".into()),
        pci_vendor_id: Some("0x10de".into()),
        pci_device_id: Some("0x1c03".into()),
        driver_kind: DriverKind::NvdriverRs,
        driver_version: "0.4.0-nvdriver-rs".into(),
        compute_arch: ComputeArch::Nvidia(NvidiaArch::Pascal),
        vram_total_mb: 6144,
        vram_free_mb: 6144,
        render_node: Some("/dev/dri/renderD128".into()),
        device_nodes: vec![
            "/dev/nvidia0".into(),
            "/dev/nvidiactl".into(),
            "/dev/nvidia-uvm".into(),
        ],
        uuid: Some("GPU-dd74a71f-8025-383a-00b6-ff9e47fc761f".into()),
        temp_celsius: Some(46),
        capabilities: HardwareCapabilities {
            pcie_p2p_unlocked: true,
            nvenc_unrestricted: true,
            dynamic_bar1: true,
            rocm_kfd: false,
            sriov_mxgpu: false,
            vulkan_radv: false,
            metal_unified_mem: false,
            backends: vec![
                "cuda".into(),
                "vulkan".into(),
                "gguf".into(),
                "compute".into(),
            ],
        },
        on_battery: false,
        author: "neon".into(),
    }
}

fn amd_rocm_device() -> GpuDevice {
    GpuDevice {
        local_id: "amd-0".into(),
        vendor: GpuVendor::Amd,
        model: "AMD Radeon RX 7900 XTX".into(),
        pci_bus_id: Some("0000:03:00.0".into()),
        pci_vendor_id: Some("0x1002".into()),
        pci_device_id: Some("0x744c".into()),
        driver_kind: DriverKind::AmdGpuKfd,
        driver_version: "amdgpu-6.11-rocm".into(),
        compute_arch: ComputeArch::Amd("gfx1100".into()),
        vram_total_mb: 24576,
        vram_free_mb: 24000,
        render_node: Some("/dev/dri/renderD129".into()),
        device_nodes: vec!["/dev/kfd".into(), "/dev/dri/renderD129".into()],
        uuid: None,
        temp_celsius: Some(52),
        capabilities: HardwareCapabilities {
            pcie_p2p_unlocked: true,
            nvenc_unrestricted: false,
            dynamic_bar1: true,
            rocm_kfd: true,
            sriov_mxgpu: true,
            vulkan_radv: true,
            metal_unified_mem: false,
            backends: vec![
                "hip".into(),
                "rocm".into(),
                "vulkan".into(),
                "gguf".into(),
                "compute".into(),
            ],
        },
        on_battery: false,
        author: "neon".into(),
    }
}

fn apple_metal_device(on_battery: bool) -> GpuDevice {
    GpuDevice {
        local_id: "apple-0".into(),
        vendor: GpuVendor::Apple,
        model: "Apple M3 Max".into(),
        pci_bus_id: None,
        pci_vendor_id: Some("0x106b".into()),
        pci_device_id: None,
        driver_kind: DriverKind::AppleMetal,
        driver_version: "metal3".into(),
        compute_arch: ComputeArch::Apple("Apple M3 Max (40 cores)".into()),
        vram_total_mb: 24576,
        vram_free_mb: 20480,
        render_node: Some("metal://default".into()),
        device_nodes: vec!["metal://default".into()],
        uuid: None,
        temp_celsius: None,
        capabilities: HardwareCapabilities {
            pcie_p2p_unlocked: false,
            nvenc_unrestricted: false,
            dynamic_bar1: false,
            rocm_kfd: false,
            sriov_mxgpu: false,
            vulkan_radv: false,
            metal_unified_mem: true,
            backends: vec!["metal".into(), "gguf".into(), "compute".into()],
        },
        on_battery,
        author: "neon".into(),
    }
}

#[test]
fn test_multinode_federated_pool_lease_and_remote_dispatch_nvidia_amd_apple() {
    let (sk, kp) = generate_keypair();
    let pubkey = kp.verifying_key_hex.clone();

    // Node A: NVIDIA nvdriver peer
    let mut node_nv = FabricDaemon::start(
        "127.0.0.1:0",
        FabricConfig {
            node_id: "debian-nv".into(),
            advertise_addr: String::new(),
            local_devices: vec![nvidia_nvdriver_device()],
            peers: vec![],
            owner_ceiling: OwnerCeiling::default(),
            on_battery: false,
            verifier: CapabilityVerifier::new([pubkey.clone()]),
        },
    )
    .expect("start nvidia daemon");

    // Node B: AMD amdgpu/amdkfd peer
    let mut node_amd = FabricDaemon::start(
        "127.0.0.1:0",
        FabricConfig {
            node_id: "workstation-amd".into(),
            advertise_addr: String::new(),
            local_devices: vec![amd_rocm_device()],
            peers: vec![],
            owner_ceiling: OwnerCeiling::default(),
            on_battery: false,
            verifier: CapabilityVerifier::new([pubkey.clone()]),
        },
    )
    .expect("start amd daemon");

    // Node C: Apple Silicon coordinator federated to NVIDIA + AMD peers
    let mut node_apple = FabricDaemon::start(
        "127.0.0.1:0",
        FabricConfig {
            node_id: "macbook-metal".into(),
            advertise_addr: String::new(),
            local_devices: vec![apple_metal_device(false)],
            peers: vec![node_nv.addr_string(), node_amd.addr_string()],
            owner_ceiling: OwnerCeiling::default(),
            on_battery: false,
            verifier: CapabilityVerifier::new([pubkey]),
        },
    )
    .expect("start apple coordinator daemon");

    let client = RpcClient::default();

    // 1. Discover unified Single-System-Image virtual GPU pool via Node C
    let (resp, _rtt) = client
        .call(
            &node_apple.addr_string(),
            &WireRequest::ListDevices {
                include_peers: true,
            },
        )
        .expect("list unified pool");

    let list = match resp {
        WireResponse::Devices(d) => d,
        other => panic!("expected Devices, got {other:?}"),
    };
    assert_eq!(list.devices.len(), 3);
    assert_eq!(list.devices[0].vgpu_id, "vgpu0");
    assert_eq!(list.devices[1].vgpu_id, "vgpu1");
    assert_eq!(list.devices[2].vgpu_id, "vgpu2");

    // 2. Acquire lease requiring nvdriver + P2P -> transparently routes to Node A (debian-nv)!
    let cmd = "sh";
    let args = vec![
        "-c".to_string(),
        "echo neon:$CE_GPU_NODE_ID:$CE_GPU_VENDOR:$CE_NVDRIVER_ACTIVE:$CE_GPU_LEASE_ID".to_string(),
    ];
    let digest = compute_workload_sha256(cmd, &args, b"");

    let cap = issue_capability(
        &sk,
        "cell:neon-test",
        vec![CapAction::Lease, CapAction::Dispatch],
        vec!["nvidia".into(), "amd".into()],
        vec!["*".into()],
        8192,
        Some(digest),
        120,
    )
    .unwrap();

    let (lease_resp, _) = client
        .call(
            &node_apple.addr_string(),
            &WireRequest::AcquireLease(AcquireLeaseRequest {
                capability: cap.clone(),
                filter: PlacementFilter {
                    vendor: Some(GpuVendor::Nvidia),
                    min_vram_mb: Some(2048),
                    require_p2p: true,
                    require_nvdriver: true,
                    require_rocm: false,
                    max_rtt_ms: Some(1000),
                    backend: Some("cuda".into()),
                    preferred_node_id: None,
                },
                requested_vram_mb: 2048,
                duration_secs: 60,
                tenant_id: "cell:llm-infer".into(),
                target_device_id: None,
            }),
        )
        .expect("acquire remote nvidia lease");

    let nv_lease = match lease_resp {
        WireResponse::LeaseGranted(l) => l,
        other => panic!("expected LeaseGranted, got {other:?}"),
    };
    assert_eq!(nv_lease.owner_node_id, "debian-nv");
    assert_eq!(nv_lease.vendor, GpuVendor::Nvidia);
    assert!(nv_lease
        .cgroup_plan
        .systemd_dropin
        .contains("DeviceAllow=/dev/nvidia0 rw"));

    // 3. Dispatch digest-pinned workload through coordinator -> executes on Node A over TCP!
    let (disp_resp, _) = client
        .call(
            &node_apple.addr_string(),
            &WireRequest::DispatchKernel(DispatchKernelRequest {
                capability: cap.clone(),
                lease_id: nv_lease.lease_id.clone(),
                command: cmd.to_string(),
                args,
                stdin_utf8: None,
                backend: Some("cuda".into()),
                timeout_secs: Some(10),
            }),
        )
        .expect("dispatch remote kernel");

    let receipt = match disp_resp {
        WireResponse::DispatchResult(r) => r,
        other => panic!("expected DispatchResult, got {other:?}"),
    };
    assert_eq!(receipt.exit_code, 0);
    assert_eq!(receipt.executed_on_node, "debian-nv");
    assert_eq!(receipt.author, "neon");
    assert!(receipt
        .stdout
        .contains("neon:debian-nv:nvidia:1:"));

    // 4. Acquire AMD ROCm lease through coordinator -> transparently routes to Node B!
    let amd_cmd = "sh";
    let amd_args = vec![
        "-c".to_string(),
        "echo amd:$CE_GPU_NODE_ID:$HIP_VISIBLE_DEVICES:$CE_GPU_RENDER_NODE".to_string(),
    ];
    let amd_digest = compute_workload_sha256(amd_cmd, &amd_args, b"");
    let amd_cap = issue_capability(
        &sk,
        "cell:rocm-trainer",
        vec![CapAction::Lease, CapAction::Dispatch],
        vec!["amd".into()],
        vec!["*".into()],
        16384,
        Some(amd_digest),
        120,
    )
    .unwrap();

    let (amd_lease_resp, _) = client
        .call(
            &node_apple.addr_string(),
            &WireRequest::AcquireLease(AcquireLeaseRequest {
                capability: amd_cap.clone(),
                filter: PlacementFilter {
                    vendor: Some(GpuVendor::Amd),
                    min_vram_mb: Some(8192),
                    require_p2p: false,
                    require_nvdriver: false,
                    require_rocm: true,
                    max_rtt_ms: Some(1000),
                    backend: Some("hip".into()),
                    preferred_node_id: None,
                },
                requested_vram_mb: 8192,
                duration_secs: 60,
                tenant_id: "cell:rocm-trainer".into(),
                target_device_id: None,
            }),
        )
        .expect("acquire remote amd lease");

    let amd_lease = match amd_lease_resp {
        WireResponse::LeaseGranted(l) => l,
        other => panic!("expected AMD LeaseGranted, got {other:?}"),
    };
    assert_eq!(amd_lease.owner_node_id, "workstation-amd");
    assert!(amd_lease
        .cgroup_plan
        .systemd_dropin
        .contains("DeviceAllow=/dev/kfd rw"));

    let (amd_disp_resp, _) = client
        .call(
            &node_apple.addr_string(),
            &WireRequest::DispatchKernel(DispatchKernelRequest {
                capability: amd_cap.clone(),
                lease_id: amd_lease.lease_id.clone(),
                command: amd_cmd.to_string(),
                args: amd_args,
                stdin_utf8: None,
                backend: Some("hip".into()),
                timeout_secs: Some(10),
            }),
        )
        .expect("dispatch remote amd kernel");
    let amd_receipt = match amd_disp_resp {
        WireResponse::DispatchResult(r) => r,
        other => panic!("expected AMD DispatchResult, got {other:?}"),
    };
    assert_eq!(amd_receipt.exit_code, 0);
    assert!(amd_receipt
        .stdout
        .contains("amd:workstation-amd:0:/dev/dri/renderD129"));

    // 5. Release both remote leases cleanly with valid Ed25519 capabilities
    let (rel_nv, _) = client
        .call(
            &node_apple.addr_string(),
            &WireRequest::ReleaseLease(ReleaseLeaseRequest {
                lease_id: nv_lease.lease_id,
                capability: Some(cap),
            }),
        )
        .unwrap();
    assert!(matches!(
        rel_nv,
        WireResponse::LeaseReleased { released: true, .. }
    ));

    let (rel_amd, _) = client
        .call(
            &node_apple.addr_string(),
            &WireRequest::ReleaseLease(ReleaseLeaseRequest {
                lease_id: amd_lease.lease_id,
                capability: Some(amd_cap),
            }),
        )
        .unwrap();
    assert!(matches!(
        rel_amd,
        WireResponse::LeaseReleased { released: true, .. }
    ));

    node_apple.shutdown();
    node_amd.shutdown();
    node_nv.shutdown();
}

#[test]
fn test_fail_closed_ed25519_ce_cap_and_owner_ceilings_over_tcp() {
    let (sk, kp) = generate_keypair();
    let (untrusted_sk, _) = generate_keypair();

    // 1. Daemon on battery with ac_power_only = true MUST reject lease
    let mut batt_daemon = FabricDaemon::start(
        "127.0.0.1:0",
        FabricConfig {
            node_id: "laptop-battery".into(),
            advertise_addr: String::new(),
            local_devices: vec![apple_metal_device(true)],
            peers: vec![],
            owner_ceiling: OwnerCeiling {
                ac_power_only: true,
                ..OwnerCeiling::default()
            },
            on_battery: true,
            verifier: CapabilityVerifier::new([kp.verifying_key_hex.clone()]),
        },
    )
    .unwrap();

    let valid_cap = issue_capability(
        &sk,
        "cell:worker",
        vec![CapAction::Lease, CapAction::Dispatch],
        vec!["*".into()],
        vec!["*".into()],
        4096,
        None,
        120,
    )
    .unwrap();

    let client = RpcClient::default();
    let (batt_resp, _) = client
        .call(
            &batt_daemon.addr_string(),
            &WireRequest::AcquireLease(AcquireLeaseRequest {
                capability: valid_cap.clone(),
                filter: PlacementFilter::default(),
                requested_vram_mb: 1024,
                duration_secs: 30,
                tenant_id: "cell:worker".into(),
                target_device_id: None,
            }),
        )
        .unwrap();
    match batt_resp {
        WireResponse::Error { code, .. } => assert_eq!(code, "OWNER_CEILING_BATTERY"),
        other => panic!("expected OWNER_CEILING_BATTERY, got {other:?}"),
    }
    batt_daemon.shutdown();

    // 2. Daemon with strict thermal + VRAM ceilings + Ed25519 verification
    let mut hot_dev = nvidia_nvdriver_device();
    hot_dev.temp_celsius = Some(92); // exceeds default 85C ceiling
    let mut thermal_daemon = FabricDaemon::start(
        "127.0.0.1:0",
        FabricConfig {
            node_id: "hot-gpu".into(),
            advertise_addr: String::new(),
            local_devices: vec![hot_dev],
            peers: vec![],
            owner_ceiling: OwnerCeiling {
                max_temp_celsius: Some(85),
                ..OwnerCeiling::default()
            },
            on_battery: false,
            verifier: CapabilityVerifier::new([kp.verifying_key_hex.clone()]),
        },
    )
    .unwrap();
    let (therm_resp, _) = client
        .call(
            &thermal_daemon.addr_string(),
            &WireRequest::AcquireLease(AcquireLeaseRequest {
                capability: valid_cap.clone(),
                filter: PlacementFilter::default(),
                requested_vram_mb: 1024,
                duration_secs: 30,
                tenant_id: "cell:worker".into(),
                target_device_id: None,
            }),
        )
        .unwrap();
    match therm_resp {
        WireResponse::Error { code, .. } => assert_eq!(code, "OWNER_CEILING_THERMAL"),
        other => panic!("expected OWNER_CEILING_THERMAL, got {other:?}"),
    }
    thermal_daemon.shutdown();

    // 3. Cryptographic ce-cap rejections + TTL expiry reclamation on normal daemon
    let mut daemon = FabricDaemon::start(
        "127.0.0.1:0",
        FabricConfig {
            node_id: "sovereign-nv".into(),
            advertise_addr: String::new(),
            local_devices: vec![nvidia_nvdriver_device()],
            peers: vec![],
            owner_ceiling: OwnerCeiling::default(),
            on_battery: false,
            verifier: CapabilityVerifier::new([kp.verifying_key_hex.clone()]),
        },
    )
    .unwrap();

    // 3a. Untrusted issuer rejected fail-closed
    let rogue_cap = issue_capability(
        &untrusted_sk,
        "cell:rogue",
        vec![CapAction::Admin],
        vec!["*".into()],
        vec!["*".into()],
        65536,
        None,
        300,
    )
    .unwrap();
    let (rogue_resp, _) = client
        .call(
            &daemon.addr_string(),
            &WireRequest::AcquireLease(AcquireLeaseRequest {
                capability: rogue_cap,
                filter: PlacementFilter::default(),
                requested_vram_mb: 512,
                duration_secs: 10,
                tenant_id: "cell:rogue".into(),
                target_device_id: None,
            }),
        )
        .unwrap();
    assert!(matches!(
        rogue_resp,
        WireResponse::Error { ref code, .. } if code == "CAP_DENIED"
    ));

    // 3b. Expired token rejected fail-closed
    let now = unix_now_secs();
    let expired_cap = sign_claims(
        &sk,
        CapabilityClaims {
            token_id: "cap_expired_test".into(),
            issuer_pubkey_hex: kp.verifying_key_hex.clone(),
            subject: "cell:old".into(),
            actions: vec![CapAction::Lease],
            allowed_vendors: vec!["nvidia".into()],
            allowed_devices: vec!["*".into()],
            max_vram_mb: 4096,
            code_sha256: None,
            issued_at_unix: now.saturating_sub(120),
            expires_at_unix: now.saturating_sub(10),
            nonce_hex: "deadbeef".into(),
            author: "neon".into(),
        },
    )
    .unwrap();
    let (exp_resp, _) = client
        .call(
            &daemon.addr_string(),
            &WireRequest::AcquireLease(AcquireLeaseRequest {
                capability: expired_cap,
                filter: PlacementFilter::default(),
                requested_vram_mb: 512,
                duration_secs: 10,
                tenant_id: "cell:old".into(),
                target_device_id: None,
            }),
        )
        .unwrap();
    assert!(matches!(
        exp_resp,
        WireResponse::Error { ref code, .. } if code == "CAP_DENIED"
    ));

    // 3c. Digest-pinned DispatchKernel rejects mismatched command fail-closed
    let good_cmd = "echo";
    let good_args = vec!["authorized".into()];
    let good_sha = compute_workload_sha256(good_cmd, &good_args, b"");
    let pinned_cap = issue_capability(
        &sk,
        "cell:pinned",
        vec![CapAction::Lease, CapAction::Dispatch],
        vec!["nvidia".into()],
        vec!["*".into()],
        4096,
        Some(good_sha),
        60,
    )
    .unwrap();

    // Acquire 1-second TTL lease to also verify automatic expiry
    let (l_resp, _) = client
        .call(
            &daemon.addr_string(),
            &WireRequest::AcquireLease(AcquireLeaseRequest {
                capability: pinned_cap.clone(),
                filter: PlacementFilter::default(),
                requested_vram_mb: 3000,
                duration_secs: 2,
                tenant_id: "cell:pinned".into(),
                target_device_id: None,
            }),
        )
        .unwrap();
    let lease = match l_resp {
        WireResponse::LeaseGranted(l) => l,
        other => panic!("expected LeaseGranted, got {other:?}"),
    };

    // Attempt to dispatch an unauthorized command with pinned_cap -> CAP_DENIED
    let (bad_disp, _) = client
        .call(
            &daemon.addr_string(),
            &WireRequest::DispatchKernel(DispatchKernelRequest {
                capability: pinned_cap.clone(),
                lease_id: lease.lease_id.clone(),
                command: "echo".into(),
                args: vec!["TAMPERED_PAYLOAD".into()],
                stdin_utf8: None,
                backend: None,
                timeout_secs: Some(5),
            }),
        )
        .unwrap();
    assert!(matches!(
        bad_disp,
        WireResponse::Error { ref code, .. } if code == "CAP_DENIED"
    ));

    // Wait for 2-second TTL expiry and verify VRAM is automatically reclaimed
    thread::sleep(Duration::from_secs(3));
    let (status_resp, _) = client
        .call(&daemon.addr_string(), &WireRequest::Status)
        .unwrap();
    match status_resp {
        WireResponse::StatusReport(s) => assert_eq!(s.active_lease_count, 0),
        other => panic!("expected StatusReport, got {other:?}"),
    }

    // Revoke token and confirm fail-closed rejection
    daemon
        .state
        .lock()
        .unwrap()
        .revoke_capability(pinned_cap.claims.token_id.clone());
    let (rev_resp, _) = client
        .call(
            &daemon.addr_string(),
            &WireRequest::AcquireLease(AcquireLeaseRequest {
                capability: pinned_cap,
                filter: PlacementFilter::default(),
                requested_vram_mb: 512,
                duration_secs: 10,
                tenant_id: "cell:pinned".into(),
                target_device_id: None,
            }),
        )
        .unwrap();
    assert!(matches!(
        rev_resp,
        WireResponse::Error { ref code, .. } if code == "CAP_DENIED"
    ));

    daemon.shutdown();
}

#[test]
fn test_dotcell_and_native_cewire_and_cemount_backwards_compatibility() {
    // 1. Validate both .cell/dna.json and cell.toml exist and match
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let check = validate_dual_manifests(manifest_dir).expect("dual manifest check");
    assert!(check.dna_json_valid);
    assert!(check.cell_toml_valid);
    assert!(check.backward_compatible);
    assert_eq!(check.author, "neon");
    assert!(check.op_names.contains(&"AcquireLease".to_string()));
    assert!(check.op_names.contains(&"DispatchKernel".to_string()));

    // 2. Spin up live daemon and exercise BOTH .cell bridge and native ce-wire bridge
    let (sk, kp) = generate_keypair();
    let mut daemon = FabricDaemon::start(
        "127.0.0.1:0",
        FabricConfig {
            node_id: "bridge-node".into(),
            advertise_addr: String::new(),
            local_devices: vec![nvidia_nvdriver_device(), amd_rocm_device()],
            peers: vec![],
            owner_ceiling: OwnerCeiling::default(),
            on_battery: false,
            verifier: CapabilityVerifier::new([kp.verifying_key_hex]),
        },
    )
    .unwrap();

    // 2a. .cell bridge: ListDevices + ExportCeMount
    let dot_list = invoke_dotcell_op(
        &daemon.addr_string(),
        DotCellInvocation {
            op: "ListDevices".into(),
            payload: json!({ "include_peers": true }),
        },
    )
    .expect("dotcell ListDevices");
    assert_eq!(dot_list["bridge"], "ce-dotcell");
    assert_eq!(dot_list["author"], "neon");

    let cemount = invoke_dotcell_op(
        &daemon.addr_string(),
        DotCellInvocation {
            op: "ExportCeMount".into(),
            payload: json!({}),
        },
    )
    .expect("dotcell ExportCeMount");
    assert_eq!(cemount["schema"], "ce-mount/gpu-inventory@1");
    assert_eq!(cemount["devices"].as_array().unwrap().len(), 2);

    // 2b. Native Rust ce-wire bridge: AcquireLease -> DispatchKernel -> ReleaseLease
    let cmd = "echo";
    let args = vec!["ce-wire-compat-ok".to_string()];
    let digest = compute_workload_sha256(cmd, &args, b"");
    let cap = issue_capability(
        &sk,
        "cell:rust-ce-wire-caller",
        vec![CapAction::Lease, CapAction::Dispatch],
        vec!["nvidia".into()],
        vec!["*".into()],
        4096,
        Some(digest),
        120,
    )
    .unwrap();

    let wire_lease = invoke_cewire_envelope(
        &daemon.addr_string(),
        CeWireEnvelope {
            api: "ce.gpu-fabric".into(),
            method: "AcquireLease".into(),
            params: json!({
                "capability": cap,
                "filter": {
                    "vendor": "nvidia",
                    "require_nvdriver": true,
                    "require_p2p": true,
                    "require_rocm": false
                },
                "requested_vram_mb": 1024,
                "duration_secs": 60,
                "tenant_id": "cell:rust-ce-wire-caller"
            }),
        },
    )
    .expect("ce-wire AcquireLease");
    assert_eq!(wire_lease["bridge"], "ce-wire");
    let lease_id = wire_lease["response"]["data"]["lease_id"]
        .as_str()
        .expect("lease_id")
        .to_string();

    // Dispatch through .cell bridge using the lease acquired by native ce-wire!
    let dot_disp = invoke_dotcell_op(
        &daemon.addr_string(),
        DotCellInvocation {
            op: "DispatchKernel".into(),
            payload: json!({
                "capability": cap,
                "lease_id": lease_id,
                "command": cmd,
                "args": args
            }),
        },
    )
    .expect("dotcell DispatchKernel");
    assert_eq!(dot_disp["response"]["data"]["exit_code"], 0);
    assert!(dot_disp["response"]["data"]["stdout"]
        .as_str()
        .unwrap()
        .contains("ce-wire-compat-ok"));

    // Release through native ce-wire bridge with valid Ed25519 capability
    let wire_rel = invoke_cewire_envelope(
        &daemon.addr_string(),
        CeWireEnvelope {
            api: "ce.gpu-fabric".into(),
            method: "ReleaseLease".into(),
            params: json!({
                "lease_id": lease_id,
                "capability": cap,
            }),
        },
    )
    .expect("ce-wire ReleaseLease");
    assert_eq!(wire_rel["response"]["data"]["released"], true);

    daemon.shutdown();
}

#[test]
fn test_rt13_authenticated_release_lease_rejects_unauth_and_wrong_tenant() {
    let (sk, kp) = generate_keypair();
    let mut daemon = FabricDaemon::start(
        "127.0.0.1:0",
        FabricConfig {
            node_id: "rt13-auth-node".into(),
            advertise_addr: String::new(),
            local_devices: vec![nvidia_nvdriver_device()],
            peers: vec![],
            owner_ceiling: OwnerCeiling::default(),
            on_battery: false,
            verifier: CapabilityVerifier::new([kp.verifying_key_hex]),
        },
    )
    .unwrap();

    let victim_cap = issue_capability(
        &sk,
        "tenant:victim",
        vec![CapAction::Lease, CapAction::Dispatch],
        vec!["*".into()],
        vec!["*".into()],
        4096,
        None,
        300,
    )
    .unwrap();
    let attacker_cap = issue_capability(
        &sk,
        "tenant:attacker",
        vec![CapAction::Lease, CapAction::Dispatch],
        vec!["*".into()],
        vec!["*".into()],
        4096,
        None,
        300,
    )
    .unwrap();
    let admin_cap = issue_capability(
        &sk,
        "host:gameguard-admin",
        vec![CapAction::Admin],
        vec!["*".into()],
        vec!["*".into()],
        0,
        None,
        300,
    )
    .unwrap();

    let client = RpcClient::default();
    let (l_resp, _) = client
        .call(
            &daemon.addr_string(),
            &WireRequest::AcquireLease(AcquireLeaseRequest {
                capability: victim_cap.clone(),
                filter: PlacementFilter::default(),
                requested_vram_mb: 2048,
                duration_secs: 60,
                tenant_id: "tenant:victim".into(),
                target_device_id: None,
            }),
        )
        .unwrap();
    let lease = match l_resp {
        WireResponse::LeaseGranted(l) => l,
        other => panic!("expected LeaseGranted, got {other:?}"),
    };

    // 1. Missing capability -> CAP_DENIED
    let (r_none, _) = client
        .call(
            &daemon.addr_string(),
            &WireRequest::ReleaseLease(ReleaseLeaseRequest {
                lease_id: lease.lease_id.clone(),
                capability: None,
            }),
        )
        .unwrap();
    assert!(matches!(
        r_none,
        WireResponse::Error { ref code, .. } if code == "CAP_DENIED"
    ));

    // 2. Wrong tenant valid cap -> CAP_DENIED
    let (r_wrong, _) = client
        .call(
            &daemon.addr_string(),
            &WireRequest::ReleaseLease(ReleaseLeaseRequest {
                lease_id: lease.lease_id.clone(),
                capability: Some(attacker_cap),
            }),
        )
        .unwrap();
    assert!(matches!(
        r_wrong,
        WireResponse::Error { ref code, .. } if code == "CAP_DENIED"
    ));

    // 3. Lease is STILL active!
    let (st_resp, _) = client
        .call(&daemon.addr_string(), &WireRequest::Status)
        .unwrap();
    match st_resp {
        WireResponse::StatusReport(s) => assert_eq!(s.active_lease_count, 1),
        other => panic!("expected StatusReport, got {other:?}"),
    }

    // 4. Host gpu:admin (GameGuard) cap -> succeeds!
    let (r_admin, _) = client
        .call(
            &daemon.addr_string(),
            &WireRequest::ReleaseLease(ReleaseLeaseRequest {
                lease_id: lease.lease_id,
                capability: Some(admin_cap),
            }),
        )
        .unwrap();
    assert!(matches!(
        r_admin,
        WireResponse::LeaseReleased { released: true, .. }
    ));

    daemon.shutdown();
}

#[test]
fn test_rt15_midflight_sigkill_preemption_and_shard_checkpoint_reroute() {
    let (sk, kp) = generate_keypair();
    let mut primary = FabricDaemon::start(
        "127.0.0.1:0",
        FabricConfig {
            node_id: "gamer-primary-00".into(),
            advertise_addr: String::new(),
            local_devices: vec![nvidia_nvdriver_device()],
            peers: vec![],
            owner_ceiling: OwnerCeiling::default(),
            on_battery: false,
            verifier: CapabilityVerifier::new([kp.verifying_key_hex.clone()]),
        },
    )
    .unwrap();
    let mut standby = FabricDaemon::start(
        "127.0.0.1:0",
        FabricConfig {
            node_id: "gamer-standby-01".into(),
            advertise_addr: String::new(),
            local_devices: vec![amd_rocm_device()],
            peers: vec![],
            owner_ceiling: OwnerCeiling::default(),
            on_battery: false,
            verifier: CapabilityVerifier::new([kp.verifying_key_hex]),
        },
    )
    .unwrap();

    let cap = issue_capability(
        &sk,
        "moe-orchestrator",
        vec![CapAction::Lease, CapAction::Dispatch],
        vec!["*".into()],
        vec!["*".into()],
        16384,
        None,
        300,
    )
    .unwrap();
    let admin_cap = issue_capability(
        &sk,
        "gameguard-host",
        vec![CapAction::Admin],
        vec!["*".into()],
        vec!["*".into()],
        0,
        None,
        300,
    )
    .unwrap();

    let client = RpcClient::default();

    // Part A: Mid-flight SIGKILL preemption via ReleaseLease (<100ms!)
    let (l1_resp, _) = client
        .call(
            &primary.addr_string(),
            &WireRequest::AcquireLease(AcquireLeaseRequest {
                capability: cap.clone(),
                filter: PlacementFilter::default(),
                requested_vram_mb: 2048,
                duration_secs: 60,
                tenant_id: "moe-stage-00".into(),
                target_device_id: None,
            }),
        )
        .unwrap();
    let lease1 = match l1_resp {
        WireResponse::LeaseGranted(l) => l,
        other => panic!("expected LeaseGranted, got {other:?}"),
    };

    let p_addr = primary.addr_string();
    let cap_bg = cap.clone();
    let lid_bg = lease1.lease_id.clone();
    let disp_handle = thread::spawn(move || {
        let cli = RpcClient::default();
        cli.call(
            &p_addr,
            &WireRequest::DispatchKernel(DispatchKernelRequest {
                capability: cap_bg,
                lease_id: lid_bg,
                command: "/bin/sleep".into(),
                args: vec!["2".into()],
                stdin_utf8: None,
                backend: None,
                timeout_secs: Some(5),
            }),
        )
    });

    thread::sleep(Duration::from_millis(60));
    let t_preempt = std::time::Instant::now();
    let (rel_resp, _) = client
        .call(
            &primary.addr_string(),
            &WireRequest::ReleaseLease(ReleaseLeaseRequest {
                lease_id: lease1.lease_id,
                capability: Some(admin_cap.clone()),
            }),
        )
        .unwrap();
    let disp_res = disp_handle.join().unwrap().unwrap();
    let preempt_ms = t_preempt.elapsed().as_millis();

    match rel_resp {
        WireResponse::LeaseReleased {
            released,
            preempted_pids,
            ..
        } => {
            assert!(released);
            assert!(
                !preempted_pids.is_empty(),
                "ReleaseLease must record SIGKILLed child PID"
            );
        }
        other => panic!("expected LeaseReleased, got {other:?}"),
    }
    match disp_res.0 {
        WireResponse::DispatchResult(r) => {
            assert_ne!(r.exit_code, 0, "preempted kernel must not exit 0");
        }
        WireResponse::Error { code, .. } if code == "LEASE_PREEMPTED" => {}
        other => panic!("unexpected dispatch response after preemption: {other:?}"),
    }
    assert!(
        preempt_ms < 100,
        "GameGuard SIGKILL preemption must complete in <100ms, took {preempt_ms}ms"
    );

    // Part B: CheckpointShard (with preempt_on_checkpoint) + RerouteShard to standby peer!
    let (l2_resp, _) = client
        .call(
            &primary.addr_string(),
            &WireRequest::AcquireLease(AcquireLeaseRequest {
                capability: cap.clone(),
                filter: PlacementFilter::default(),
                requested_vram_mb: 2048,
                duration_secs: 60,
                tenant_id: "moe-stage-05".into(),
                target_device_id: None,
            }),
        )
        .unwrap();
    let lease2 = match l2_resp {
        WireResponse::LeaseGranted(l) => l,
        other => panic!("expected LeaseGranted, got {other:?}"),
    };

    let kv_payload_hex = hex::encode(b"kv-cache-layer-16-to-23-token-offset-4096-state");
    let (ckpt_resp, _) = client
        .call(
            &primary.addr_string(),
            &WireRequest::CheckpointShard(CheckpointShardRequest {
                capability: cap.clone(),
                lease_id: lease2.lease_id,
                shard_id: "moe-671b-stage-05".into(),
                model_id: "deepseek-v3-671b-q4".into(),
                layer_start: 16,
                layer_end: 23,
                token_offset: 4096,
                kv_state_hex: kv_payload_hex.clone(),
                preempt_on_checkpoint: true,
            }),
        )
        .unwrap();
    let ckpt = match ckpt_resp {
        WireResponse::ShardCheckpointed(c) => c,
        other => panic!("expected ShardCheckpointed, got {other:?}"),
    };
    assert_eq!(ckpt.token_offset, 4096);
    assert!(!ckpt.checkpoint_token.is_empty());

    // Reroute checkpointed shard from primary to standby GPU peer over TCP!
    let (reroute_resp, _) = client
        .call(
            &primary.addr_string(),
            &WireRequest::RerouteShard(RerouteShardRequest {
                capability: cap,
                checkpoint: ckpt.clone(),
                target_peer_addr: Some(standby.addr_string()),
                requested_vram_mb: 8192,
                duration_secs: 120,
                tenant_id: "moe-stage-05".into(),
                filter: PlacementFilter::default(),
                kv_state_hex: kv_payload_hex,
            }),
        )
        .unwrap();
    let receipt = match reroute_resp {
        WireResponse::ShardRerouted(r) => r,
        other => panic!("expected ShardRerouted, got {other:?}"),
    };
    assert!(receipt.kv_state_verified);
    assert_eq!(receipt.resumed_token_offset, 4096);
    assert_eq!(receipt.from_node_id, "gamer-primary-00");
    assert_eq!(receipt.to_node_id, "gamer-standby-01");
    assert_eq!(receipt.new_lease.owner_node_id, "gamer-standby-01");

    primary.shutdown();
    standby.shutdown();
}
