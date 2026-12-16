//! [neon] author: neon
//! End-to-end integration tests for `ce-installer`:
//! - Disk safety & USB/boot stick protection
//! - Skin & role config generation (`shop-host`, `school-studio`, `headless-compute-worker`)
//! - Ed25519 `ce-cap/v1` capability enforcement & manifest tamper rejection
//! - SHA-256 SquashFS integrity verification
//! - Full dry-run install into temp rootfs + 20-point post-install bootability verification
//! - 1280x720 preview PNG + GRUB/Plymouth sprite generation

use ce_installer::cap::{
    now_unix, CapabilityToken, SovereignIdentity, SCOPE_OS_SKIN_SET,
};
use ce_installer::disk::{
    auto_pick_safe_disk, evaluate_disk, sample_lab_inventory, validate_target_selection,
    BlockDevice, BusTransport, DiskError, FirmwareMode,
};
use ce_installer::install::{
    execute_install, sha256_file, verify_bootability, ExecutionMode, InstallPlan, InstallRequest,
    SquashFsLayer,
};
use ce_installer::network::{build_server_profile, BuilderKitConfig, OwnerCeilings, WifiConfig};
use ce_installer::preview::{render_all_previews, render_boot_assets};
use ce_installer::profile::{all_skins, DeviceRole};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("ce-installer-int-{tag}-{nanos}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn integration_usb_stick_and_fleet_markers_are_always_excluded() {
    let inv = vec![
        evaluate_disk(BlockDevice {
            name: "sda".to_string(),
            path: "/dev/sda".to_string(),
            model: "Kingston DataTraveler USB".to_string(),
            serial: "USB-BOOT-01".to_string(),
            size_bytes: 64 * 1024 * 1024 * 1024,
            transport: BusTransport::Usb,
            removable: true,
            mounted_partitions: vec!["/run/live/medium".to_string()],
            is_running_root: false,
            boot_markers: vec!["fleet/ce-fleet-uplink.sh".to_string()],
        }),
        evaluate_disk(BlockDevice {
            name: "nvme0n1".to_string(),
            path: "/dev/nvme0n1".to_string(),
            model: "WD Black SN770 1TB".to_string(),
            serial: "WD-998877".to_string(),
            size_bytes: 1_000_000_000_000,
            transport: BusTransport::Nvme,
            removable: false,
            mounted_partitions: vec![],
            is_running_root: false,
            boot_markers: vec![],
        }),
    ];

    let picked = auto_pick_safe_disk(&inv).unwrap();
    assert_eq!(picked.device.path, "/dev/nvme0n1");

    let err = validate_target_selection(&inv, "/dev/sda", "ERASE-SDA").unwrap_err();
    assert!(matches!(err, DiskError::Protected { .. }));
}

#[test]
fn integration_rejects_unprivileged_or_tampered_ed25519_capability() {
    let work = tmp_dir("cap");
    let layer = work.join("base.squashfs");
    fs::write(&layer, b"squashfs-content-123").unwrap();
    let (sha, size) = sha256_file(&layer).unwrap();

    let inv = sample_lab_inventory();
    let sovereign = SovereignIdentity::generate();
    let attacker = SovereignIdentity::generate();

    // Attenuated token that ONLY grants skin set (missing disk/rootfs/boot scopes)
    let narrow_cap = CapabilityToken::mint_root(
        &sovereign.signing_key,
        &sovereign.verifying_key,
        sovereign.node_id.clone(),
        vec![SCOPE_OS_SKIN_SET.to_string()],
        now_unix(),
        3600,
    );

    let req = InstallRequest {
        target_disk: "/dev/nvme0n1".to_string(),
        consent_token: "ERASE-NVME0N1".to_string(),
        firmware: FirmwareMode::Uefi,
        skin_id: "school-studio".to_string(),
        role: DeviceRole::FullDesktop,
        username: "student".to_string(),
        mesh_name: "kibera-lab-01".to_string(),
        wifi: None,
        ceilings: OwnerCeilings::default(),
        builder_kit: BuilderKitConfig::enabled_for("kibera-lab-01"),
        squashfs_layers: vec![SquashFsLayer {
            name: "base".to_string(),
            path: layer,
            expected_sha256: sha,
            size_bytes: size,
        }],
        owner_org_pk_hex: None,
        build_server: build_server_profile(""),
    };

    let plan_narrow = InstallPlan::build_signed(&req, &inv, &sovereign, Some(narrow_cap)).unwrap();
    let err = execute_install(
        &plan_narrow,
        &sovereign,
        ExecutionMode::DryRun,
        &work.join("root1"),
        None,
    )
    .unwrap_err();
    assert!(err.to_string().contains("ce-cap/v1"));

    // Plan signed with untrusted root must fail verification
    let mut forged = InstallPlan::build_signed(&req, &inv, &sovereign, None).unwrap();
    assert!(forged.verify_integrity(&[attacker.public_key_hex.clone()]).is_err());

    // Tampered skin_id after signing must fail digest/signature verification
    forged.profile.skin_id = "defab-tactical".to_string();
    assert!(forged.verify_integrity(&[sovereign.public_key_hex.clone()]).is_err());

    let _ = fs::remove_dir_all(&work);
}

#[test]
fn integration_full_dry_run_for_desktop_cluster_and_headless_worker() {
    let work = tmp_dir("modes");
    let layer1 = work.join("ce-os-base.squashfs");
    let layer2 = work.join("ce-builder-kit.squashfs");
    fs::write(&layer1, b"ce-os-base-layer-v1").unwrap();
    fs::write(&layer2, b"ce-builder-kit-layer-v1").unwrap();
    let (sha1, sz1) = sha256_file(&layer1).unwrap();
    let (sha2, sz2) = sha256_file(&layer2).unwrap();

    let inv = sample_lab_inventory();

    // 1. Shop Host Cluster + Builder Kit + Wi-Fi
    let id1 = SovereignIdentity::generate();
    let req1 = InstallRequest {
        target_disk: "/dev/nvme0n1".to_string(),
        consent_token: "ERASE-NVME0N1".to_string(),
        firmware: FirmwareMode::Uefi,
        skin_id: "shop-host".to_string(),
        role: DeviceRole::ShopSchoolCluster,
        username: "shop".to_string(),
        mesh_name: "moms-shop".to_string(),
        wifi: Some(WifiConfig {
            ssid: "MomsShop5G".to_string(),
            psk: "shop-mesh-pass".to_string(),
            hidden: false,
            metered: false,
        }),
        ceilings: OwnerCeilings::default(),
        builder_kit: BuilderKitConfig::enabled_for("moms-shop"),
        squashfs_layers: vec![
            SquashFsLayer {
                name: "ce-os-base".to_string(),
                path: layer1.clone(),
                expected_sha256: sha1.clone(),
                size_bytes: sz1,
            },
            SquashFsLayer {
                name: "ce-builder-kit".to_string(),
                path: layer2.clone(),
                expected_sha256: sha2,
                size_bytes: sz2,
            },
        ],
        owner_org_pk_hex: None,
        build_server: build_server_profile(""),
    };
    let plan1 = InstallPlan::build_signed(&req1, &inv, &id1, None).unwrap();
    let root1 = work.join("root-shop");
    let rep1 = execute_install(&plan1, &id1, ExecutionMode::DryRun, &root1, None).unwrap();
    assert!(rep1.bootability.bootable);
    assert!(rep1.bootability.checks.len() >= 18);
    assert!(root1.join("var/lib/systemd/linger/shop").exists());
    assert!(root1.join("usr/local/bin/ce-publish").exists());

    // Re-verify independently via verify_bootability()
    let recheck = verify_bootability(&root1).unwrap();
    assert!(recheck.bootable);

    // 2. Headless Compute Worker (BIOS/CSM, no Builder Kit)
    let id2 = SovereignIdentity::generate();
    let req2 = InstallRequest {
        target_disk: "/dev/nvme0n1".to_string(),
        consent_token: "ERASE-NVME0N1".to_string(),
        firmware: FirmwareMode::BiosCsm,
        skin_id: "obsidian-glass".to_string(),
        role: DeviceRole::HeadlessComputeWorker,
        username: "worker".to_string(),
        mesh_name: "rack-worker-07".to_string(),
        wifi: None,
        ceilings: OwnerCeilings::default(),
        builder_kit: BuilderKitConfig::disabled(),
        squashfs_layers: vec![SquashFsLayer {
            name: "ce-os-base".to_string(),
            path: layer1,
            expected_sha256: sha1,
            size_bytes: sz1,
        }],
        owner_org_pk_hex: None,
        build_server: build_server_profile(""),
    };
    let plan2 = InstallPlan::build_signed(&req2, &inv, &id2, None).unwrap();
    assert_eq!(plan2.partitions.len(), 1);
    let root2 = work.join("root-headless");
    let rep2 = execute_install(&plan2, &id2, ExecutionMode::DryRun, &root2, None).unwrap();
    assert!(rep2.bootability.bootable);
    let greetd_cfg = fs::read_to_string(root2.join("etc/greetd/config.toml")).unwrap();
    assert!(greetd_cfg.contains("--mode headless-worker"));
    assert!(!root2.join("usr/local/bin/ce-publish").exists());

    let _ = fs::remove_dir_all(&work);
}

#[test]
fn integration_all_skins_and_preview_png_generation() {
    assert_eq!(all_skins().len(), 7);
    let work = tmp_dir("previews");
    let pngs = render_all_previews(&work.join("previews")).unwrap();
    assert_eq!(pngs.len(), 4);
    for p in &pngs {
        let data = fs::read(p).unwrap();
        assert_eq!(&data[..8], b"\x89PNG\r\n\x1a\n");
    }

    let sprites = render_boot_assets(
        Some(&work.join("grub")),
        Some(&work.join("plymouth")),
    )
    .unwrap();
    assert_eq!(sprites.len(), 13);

    let _ = fs::remove_dir_all(&work);
}
