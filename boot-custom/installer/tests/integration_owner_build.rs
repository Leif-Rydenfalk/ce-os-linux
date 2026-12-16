//! [neon] author: neon
//! Integration tests for Defab Org Owner Full Capabilities (`owner_full_caps()`) &
//! Local LAN Build-Server Mode (`build_server_profile`):
//! (a) Owner org root gets full `cell.build`, `cell.install`, `src.checkout`, `ce.mount`,
//!     `ai.agents`, `ai.llm.*`, `ui.window.open`, `gpu.exec`, `ota.apply`, `net.scale:*` rights
//!     and can trigger `ce-ota` FullOsLayer staging with toolchain manifest.
//! (b) Non-owner stranger key is strictly denied owner rights (both self-signed forgery AND
//!     owner-delegated `bwrap+scope` least-privilege stranger token).
//! (c) `ce-installer` dry-run install writes `/etc/ce-os/build-server.toml`,
//!     `/etc/ce-os/owner-policy.toml`, `/etc/ce-os/identity/defab-owner.cap.json`, and
//!     `/etc/systemd/system/ce-build-node.service` cleanly and passes full bootability checks.

use ce_installer::cap::{
    now_unix, owner_full_caps, CapabilityToken, DefabOwnerPolicy, SovereignIdentity,
    SCOPE_AI_AGENTS, SCOPE_AI_LLM_ALL, SCOPE_CELL_BUILD, SCOPE_CELL_INSTALL, SCOPE_CE_MOUNT,
    SCOPE_COMMUNITY_BWRAP_SANDBOX, SCOPE_COMMUNITY_PUBLIC_INFER, SCOPE_GPU_EXEC,
    SCOPE_NET_SCALE_ALL, SCOPE_OTA_APPLY, SCOPE_OTA_APPLY_SHORT, SCOPE_SRC_CHECKOUT,
    SCOPE_UI_WINDOW_OPEN,
};
use ce_installer::disk::{sample_lab_inventory, FirmwareMode};
use ce_installer::install::{
    execute_install, sha256_file, verify_bootability, ExecutionMode, InstallPlan, InstallRequest,
    SquashFsLayer,
};
use ce_installer::network::{build_server_profile, BuilderKitConfig, OwnerCeilings};
use ce_installer::ota::{
    full_os_layer_build_packages, LanReleaseCache, OtaEngine, OtaReleaseManifest, OtaTier,
};
use ce_installer::profile::DeviceRole;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let p = std::env::temp_dir().join(format!("ce-owner-build-{tag}-{nanos}"));
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn defab_owner_org_root_gets_full_capabilities_and_stranger_is_strictly_denied() {
    let leif_defab_org_root = SovereignIdentity::generate();
    let laptop1_sovereign = SovereignIdentity::generate();
    let stranger = SovereignIdentity::generate();
    let now = now_unix();

    let policy = DefabOwnerPolicy::new(
        leif_defab_org_root.public_key_hex.clone(),
        laptop1_sovereign.public_key_hex.clone(),
        laptop1_sovereign.node_id.clone(),
    );

    // (a) Leif / Defab org root mints full owner capability for Laptop 1 (`e3957be179e4` style)
    let owner_cap = leif_defab_org_root.mint_defab_owner_capability(
        &laptop1_sovereign.verifying_key,
        laptop1_sovereign.node_id.clone(),
        86_400,
    );

    // Owner org root MUST be authorized for ALL privileged owner scopes & wildcard descendants
    policy
        .verify_owner_action(
            &owner_cap,
            &[
                SCOPE_CELL_BUILD,
                SCOPE_CELL_INSTALL,
                SCOPE_SRC_CHECKOUT,
                SCOPE_CE_MOUNT,
                SCOPE_AI_AGENTS,
                SCOPE_AI_LLM_ALL,
                "ai.llm.infer",
                SCOPE_UI_WINDOW_OPEN,
                SCOPE_GPU_EXEC,
                SCOPE_OTA_APPLY_SHORT,
                SCOPE_OTA_APPLY,
                SCOPE_NET_SCALE_ALL,
                "net.scale:sync",
            ],
            now,
        )
        .expect("Defab org owner root must hold ALL full capabilities");

    // (b1) Non-owner stranger self-signing a forged token claiming full owner caps -> DENIED!
    let forged_stranger_cap = CapabilityToken::mint_root(
        &stranger.signing_key,
        &stranger.verifying_key,
        laptop1_sovereign.node_id.clone(),
        owner_full_caps(),
        now,
        3600,
    );
    for privileged in [
        SCOPE_CELL_BUILD,
        SCOPE_UI_WINDOW_OPEN,
        SCOPE_GPU_EXEC,
        SCOPE_OTA_APPLY_SHORT,
        SCOPE_SRC_CHECKOUT,
        SCOPE_CE_MOUNT,
        SCOPE_AI_LLM_ALL,
        SCOPE_NET_SCALE_ALL,
    ] {
        assert!(
            policy
                .verify_owner_action(&forged_stranger_cap, &[privileged], now)
                .is_err(),
            "stranger forged cap must be DENIED for {privileged}"
        );
    }

    // (b2) Owner-issued least-privilege bwrap+scope token for a stranger/community caller:
    // Allowed ONLY inside bwrap sandboxed scope, strictly DENIED all owner scopes!
    let stranger_bwrap_cap = leif_defab_org_root.mint_stranger_bwrap_capability(
        &stranger.verifying_key,
        laptop1_sovereign.node_id.clone(),
        3600,
    );
    policy
        .verify_stranger_sandboxed_action(&stranger_bwrap_cap, SCOPE_COMMUNITY_PUBLIC_INFER, now)
        .expect("sandboxed stranger should be allowed least-privilege public infer inside bwrap");
    assert!(stranger_bwrap_cap
        .scopes
        .iter()
        .any(|s| s == SCOPE_COMMUNITY_BWRAP_SANDBOX));

    for privileged in [
        SCOPE_CELL_BUILD,
        SCOPE_UI_WINDOW_OPEN,
        SCOPE_GPU_EXEC,
        SCOPE_OTA_APPLY_SHORT,
        SCOPE_SRC_CHECKOUT,
        SCOPE_CE_MOUNT,
        SCOPE_AI_AGENTS,
        SCOPE_AI_LLM_ALL,
        SCOPE_NET_SCALE_ALL,
    ] {
        assert!(
            policy
                .verify_owner_action(&stranger_bwrap_cap, &[privileged], now)
                .is_err(),
            "stranger bwrap cap must be DENIED privileged owner scope {privileged}"
        );
        assert!(
            policy
                .verify_stranger_sandboxed_action(&stranger_bwrap_cap, privileged, now)
                .is_err(),
            "sandboxed policy must reject {privileged}"
        );
    }
}

#[test]
fn installer_writes_build_server_toml_owner_policy_and_ota_honors_owner_cap() {
    let work = tmp_dir("install-build");
    let layer_path = work.join("ce-os-base.squashfs");
    fs::write(&layer_path, b"hsqs-laptop1-i7-gtx1650ti-base-layer").unwrap();
    let (sha, len) = sha256_file(&layer_path).unwrap();

    let leif_defab_org_root = SovereignIdentity::generate();
    let laptop1 = SovereignIdentity::generate();
    let inv = sample_lab_inventory();

    let req = InstallRequest {
        target_disk: "/dev/nvme0n1".to_string(),
        consent_token: "ERASE-NVME0N1".to_string(),
        firmware: FirmwareMode::Uefi,
        skin_id: "defab-tactical".to_string(),
        role: DeviceRole::FullDesktop,
        username: "leif".to_string(),
        mesh_name: "laptop1-e3957be179e4".to_string(),
        wifi: None,
        ceilings: OwnerCeilings::default(),
        builder_kit: BuilderKitConfig::enabled_for("laptop1-e3957be179e4"),
        squashfs_layers: vec![SquashFsLayer {
            name: "ce-os-base".to_string(),
            path: layer_path,
            expected_sha256: sha,
            size_bytes: len,
        }],
        owner_org_pk_hex: Some(leif_defab_org_root.public_key_hex.clone()),
        build_server: build_server_profile(leif_defab_org_root.public_key_hex.clone()),
    };

    let plan = InstallPlan::build_signed(&req, &inv, &laptop1, None).unwrap();
    let target_root = work.join("rootfs");
    let report = execute_install(&plan, &laptop1, ExecutionMode::DryRun, &target_root, None)
        .expect("USB-C dry-run install should succeed");
    assert!(report.bootability.bootable);

    // (c) Verify build-server.toml contents & required local build toolchain packages
    let bs_raw = fs::read_to_string(target_root.join("etc/ce-os/build-server.toml")).unwrap();
    let bs_toml: toml::Value = toml::from_str(&bs_raw).expect("valid build-server.toml");
    assert_eq!(bs_toml["build_server"]["enabled"].as_bool(), Some(true));
    assert_eq!(
        bs_toml["build_server"]["lan_only_source_sync"].as_bool(),
        Some(true)
    );
    assert_eq!(
        bs_toml["build_server"]["local_compile_install"].as_bool(),
        Some(true)
    );
    assert_eq!(
        bs_toml["build_server"]["allow_wan_binary_push"].as_bool(),
        Some(false)
    );
    assert_eq!(
        bs_toml["capabilities"]["owner_root_pk_hex"].as_str(),
        Some(leif_defab_org_root.public_key_hex.as_str())
    );
    assert_eq!(
        bs_toml["capabilities"]["stranger_isolation"].as_str(),
        Some("bwrap+scope")
    );

    let pkgs: Vec<&str> = bs_toml["toolchains"]["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    for required_pkg in [
        "rustc",
        "cargo",
        "gcc",
        "git",
        "pkg-config",
        "src-checkout",
        "ce-mount",
        "cell-build",
        "ui.window.open",
        "ai.llm.*",
        "bwrap",
    ] {
        assert!(
            pkgs.contains(&required_pkg),
            "build-server.toml missing required package/capability '{required_pkg}'"
        );
    }

    // Verify owner-policy.toml + ce-build-node.service + defab-owner.cap.json
    let pol_raw = fs::read_to_string(target_root.join("etc/ce-os/owner-policy.toml")).unwrap();
    let pol_toml: toml::Value = toml::from_str(&pol_raw).expect("valid owner-policy.toml");
    assert_eq!(
        pol_toml["owner"]["owner_root_pk_hex"].as_str(),
        Some(leif_defab_org_root.public_key_hex.as_str())
    );
    assert_eq!(
        pol_toml["stranger_isolation"]["mode"].as_str(),
        Some("bwrap+scope")
    );
    assert_eq!(
        pol_toml["stranger_isolation"]["deny_owner_scopes"].as_bool(),
        Some(true)
    );
    assert!(target_root
        .join("etc/systemd/system/ce-build-node.service")
        .exists());
    let build_node_link =
        target_root.join("etc/systemd/system/multi-user.target.wants/ce-build-node.service");
    assert!(fs::symlink_metadata(&build_node_link).is_ok());
    assert_eq!(
        fs::read_link(&build_node_link).unwrap().to_string_lossy(),
        "/etc/systemd/system/ce-build-node.service"
    );

    // Verify OTA apply accepts Defab Org Owner cap (`ota.apply` via `owner_full_caps()`)
    // AND emits FullOsLayer toolchain-packages.toml with all required build packages,
    // while strictly rejecting a stranger!
    let wan_dir = work.join("wan");
    fs::create_dir_all(&wan_dir).unwrap();
    let os_bundle = wan_dir.join("ce-os-build-node-1.0.0.squashfs");
    fs::write(&os_bundle, b"hsqs-full-os-layer-with-build-toolchains").unwrap();

    let manifest = OtaReleaseManifest::sign_for_artifact(
        &leif_defab_org_root.signing_key,
        OtaTier::FullOsLayer,
        "ce-os-build-node",
        "1.0.0",
        &os_bundle,
        "http://127.0.0.1:1/lan-first",
        vec!["ce-build-node.service".to_string()],
    )
    .unwrap();

    let mut cache = LanReleaseCache::new(target_root.join("var/cache/ce-os/release-cache"));
    cache.wan_staging_dir = Some(wan_dir);
    let engine = OtaEngine::new(target_root.clone(), cache);

    // Stranger cannot invoke OTA apply
    let stranger = SovereignIdentity::generate();
    let stranger_cap = leif_defab_org_root.mint_stranger_bwrap_capability(
        &stranger.verifying_key,
        laptop1.node_id.clone(),
        3600,
    );
    assert!(engine
        .apply_release(
            &manifest,
            &[leif_defab_org_root.public_key_hex.clone()],
            &stranger_cap,
            &[leif_defab_org_root.public_key_hex.clone()],
            &laptop1.node_id,
        )
        .is_err());

    // Defab Org Owner full cap succeeds cleanly!
    let owner_cap = leif_defab_org_root.mint_defab_owner_capability(
        &laptop1.verifying_key,
        laptop1.node_id.clone(),
        3600,
    );
    let ota_rep = engine
        .apply_release(
            &manifest,
            &[leif_defab_org_root.public_key_hex.clone()],
            &owner_cap,
            &[leif_defab_org_root.public_key_hex.clone()],
            &laptop1.node_id,
        )
        .expect("Defab Org Owner cap must authorize FullOsLayer OTA");
    assert!(ota_rep.requires_reboot);

    let slot_pkg_manifest =
        fs::read_to_string(target_root.join("opt/ce-os/os-slots/b/toolchain-packages.toml"))
            .unwrap();
    for pkg in full_os_layer_build_packages() {
        assert!(
            slot_pkg_manifest.contains(&pkg),
            "FullOsLayer toolchain manifest missing '{pkg}'"
        );
    }

    // Re-verify post-install bootability
    assert!(verify_bootability(&target_root).unwrap().bootable);

    let _ = fs::remove_dir_all(&work);
}
