//! [neon] author: neon
//! Comprehensive integration tests for `ce-ota` Remote OTA Update Engine:
//! 1. Ed25519 signed release verification + tampered bundle & untrusted signer rejection
//! 2. Tier 1 (`CellApp`): live hot-swap via cell.install/ce-scale (zero reboot)
//! 3. Tier 2 (`ShellFabric`): atomic A/B symlink switch in `/opt/ce-os/slots/{a,b}` (zero reboot)
//! 4. Tier 3 (`FullOsLayer`): SquashFS / Kernel / `nvdriver`+`amdgpu` A/B staging + GRUB env
//! 5. Simulated failed boot -> automatic 120s watchdog rollback to last-known-good Slot A
//! 6. Real TCP LAN peer-cache (`release-cache`) reuse so 50 laptops share 1 WAN download

use ce_installer::cap::{now_unix, CapabilityToken, SovereignIdentity, SCOPE_OS_SKIN_SET};
use ce_installer::ota::{
    evaluate_watchdog, serve_release_cache_http, FetchSource, HealthProbe, HealthSnapshot,
    LanReleaseCache, OtaEngine, OtaReleaseManifest, OtaTier, SlotHealthState, SlotId,
    WatchdogVerdict,
};
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

struct MockProbe(HealthSnapshot);
impl HealthProbe for MockProbe {
    fn check(&self) -> HealthSnapshot {
        self.0.clone()
    }
}

fn tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let p = std::env::temp_dir().join(format!("ce-ota-int-{tag}-{nanos}"));
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn integration_ota_rejects_tampered_bundle_and_missing_cap() {
    let work = tmp_dir("tamper");
    let wan_dir = work.join("wan");
    let root = work.join("rootfs");
    fs::create_dir_all(&wan_dir).unwrap();
    fs::create_dir_all(&root).unwrap();

    let good_bytes = b"verified-ce-os-shell-release-payload-v2.0";
    let art_path = wan_dir.join("ce-os-shell-2.0.tar.zst");
    fs::write(&art_path, good_bytes).unwrap();

    let release_signer = SovereignIdentity::generate();
    let device = SovereignIdentity::generate();
    let cap = device.mint_install_capability(3600);

    let manifest = OtaReleaseManifest::sign_for_artifact(
        &release_signer.signing_key,
        OtaTier::ShellFabric,
        "ce-os-shell",
        "2.0.0",
        &art_path,
        "http://127.0.0.1:1/ce-os-shell-2.0.tar.zst",
        vec!["ce-os-shell.service".to_string()],
    )
    .unwrap();

    // Corrupt WAN payload AFTER signing -> MUST be rejected before touching slot B!
    fs::write(&art_path, b"CORRUPTED-MITM-PAYLOAD-BAD").unwrap();

    let mut cache = LanReleaseCache::new(root.join("var/cache/ce-os/release-cache"));
    cache.wan_staging_dir = Some(wan_dir.clone());
    let engine = OtaEngine::new(root.clone(), cache);

    let err = engine
        .apply_release(
            &manifest,
            &[release_signer.public_key_hex.clone()],
            &cap,
            &[device.public_key_hex.clone()],
            &device.node_id,
        )
        .unwrap_err();
    assert!(
        err.to_string().contains("SHA-256") || err.to_string().contains("mismatch") || err.to_string().contains("size"),
        "expected integrity failure, got: {err}"
    );
    assert!(!root.join("opt/ce-os/slots/b/ce-os-shell-2.0.tar.zst").exists());

    // Restore clean payload, but supply a capability lacking ce.ota.apply -> MUST reject!
    fs::write(&art_path, good_bytes).unwrap();
    let narrow_cap = CapabilityToken::mint_root(
        &device.signing_key,
        &device.verifying_key,
        device.node_id.clone(),
        vec![SCOPE_OS_SKIN_SET.to_string()],
        now_unix(),
        3600,
    );
    let cap_err = engine
        .apply_release(
            &manifest,
            &[release_signer.public_key_hex.clone()],
            &narrow_cap,
            &[device.public_key_hex.clone()],
            &device.node_id,
        )
        .unwrap_err();
    assert!(cap_err.to_string().contains("ce-cap/v1"));

    let _ = fs::remove_dir_all(&work);
}

#[test]
fn integration_ota_tier1_cell_hotswap_and_tier2_atomic_ab_slot_switch() {
    let work = tmp_dir("tiers12");
    let wan_dir = work.join("wan");
    let root = work.join("rootfs");
    fs::create_dir_all(&wan_dir).unwrap();
    fs::create_dir_all(&root).unwrap();

    let signer = SovereignIdentity::generate();
    let device = SovereignIdentity::generate();
    let cap = device.mint_install_capability(3600);
    let mut cache = LanReleaseCache::new(root.join("var/cache/ce-os/release-cache"));
    cache.wan_staging_dir = Some(wan_dir.clone());
    let engine = OtaEngine::new(root.clone(), cache);

    // Tier 1: CellApp live hot-swap (zero reboot)
    let cell_path = wan_dir.join("moms-shop-1.4.0.cell");
    fs::write(&cell_path, b"cell-moms-shop-storefront-v1.4.cell").unwrap();
    let m1 = OtaReleaseManifest::sign_for_artifact(
        &signer.signing_key,
        OtaTier::CellApp,
        "ce.moms-shop",
        "1.4.0",
        &cell_path,
        "http://127.0.0.1:1/moms-shop-1.4.0.cell",
        vec!["ce-scale-worker.service".to_string()],
    )
    .unwrap();

    let rep1 = engine
        .apply_release(
            &m1,
            &[signer.public_key_hex.clone()],
            &cap,
            &[device.public_key_hex.clone()],
            &device.node_id,
        )
        .unwrap();
    assert!(!rep1.requires_reboot);
    assert_eq!(
        fs::read_link(root.join("var/lib/ce-os/cells/ce.moms-shop/current")).unwrap(),
        Path::new("1.4.0")
    );

    // Tier 2: ShellFabric atomic A/B slot switch (OS Shell + Skins + Builder Kit + GPU Fabric, zero reboot)
    let fabric_path = wan_dir.join("ce-os-fabric-2.0.0.tar.zst");
    fs::write(&fabric_path, b"ce-os-shell+skins+builder-kit+ce-gpu-fabric-v2").unwrap();
    let m2 = OtaReleaseManifest::sign_for_artifact(
        &signer.signing_key,
        OtaTier::ShellFabric,
        "ce-os-shell+ce-gpu-fabric",
        "2.0.0",
        &fabric_path,
        "http://127.0.0.1:1/ce-os-fabric-2.0.0.tar.zst",
        vec![
            "ce-os-shell.service".to_string(),
            "ce-gpu-fabric.service".to_string(),
        ],
    )
    .unwrap();

    let rep2 = engine
        .apply_release(
            &m2,
            &[signer.public_key_hex.clone()],
            &cap,
            &[device.public_key_hex.clone()],
            &device.node_id,
        )
        .unwrap();
    assert!(!rep2.requires_reboot);
    assert_eq!(rep2.target_slot, Some(SlotId::B));
    assert_eq!(rep2.state.state, SlotHealthState::Pending);
    assert_eq!(
        fs::read_link(root.join("opt/ce-os/slots/current")).unwrap(),
        Path::new("b")
    );

    // Watchdog confirms healthy slot B within 120s
    let healthy = MockProbe(HealthSnapshot {
        ce_scale_healthy: true,
        ce_door_healthy: true,
        ce_os_shell_healthy: true,
    });
    let w = evaluate_watchdog(&engine, &healthy, rep2.state.switched_at_unix + 15).unwrap();
    assert_eq!(w.verdict, WatchdogVerdict::ConfirmedNewSlot);
    assert_eq!(w.state.active_slot, SlotId::B);
    assert_eq!(w.state.last_known_good, SlotId::B);
    assert_eq!(w.state.state, SlotHealthState::Confirmed);

    let _ = fs::remove_dir_all(&work);
}

#[test]
fn integration_ota_tier3_full_os_failed_boot_triggers_automatic_rollback_to_slot_a() {
    let work = tmp_dir("rollback");
    let wan_dir = work.join("wan");
    let root = work.join("rootfs");
    fs::create_dir_all(&wan_dir).unwrap();
    fs::create_dir_all(&root).unwrap();

    let signer = SovereignIdentity::generate();
    let device = SovereignIdentity::generate();
    let cap = device.mint_install_capability(3600);
    let mut cache = LanReleaseCache::new(root.join("var/cache/ce-os/release-cache"));
    cache.wan_staging_dir = Some(wan_dir.clone());
    let engine = OtaEngine::new(root.clone(), cache);

    let os_path = wan_dir.join("ce-os-2026.12.16-nvdriver-amdgpu.squashfs");
    fs::write(&os_path, b"hsqs-ce-os-2026.12-full-squashfs-kernel-nvdriver-amdgpu").unwrap();

    let manifest = OtaReleaseManifest::sign_for_artifact(
        &signer.signing_key,
        OtaTier::FullOsLayer,
        "ce-os-kernel-nvdriver-amdgpu",
        "2026.12.16",
        &os_path,
        "http://127.0.0.1:1/ce-os-2026.12.16-nvdriver-amdgpu.squashfs",
        vec![],
    )
    .unwrap();

    let rep = engine
        .apply_release(
            &manifest,
            &[signer.public_key_hex.clone()],
            &cap,
            &[device.public_key_hex.clone()],
            &device.node_id,
        )
        .unwrap();
    assert!(rep.requires_reboot);
    assert_eq!(rep.target_slot, Some(SlotId::B));
    assert_eq!(rep.state.last_known_good, SlotId::A);
    assert!(fs::read_to_string(engine.grub_slot_env_path())
        .unwrap()
        .contains("set ce_ota_slot=b"));

    // Simulate failed post-boot: ce-os-shell crashed, monotonic elapsed = 121s (> 120s deadline!)
    let mut st = engine.load_state().unwrap();
    st.switched_at_unix = 5000;
    st.switched_boot_id = "sim-boot-1".into();
    st.switched_uptime_secs = Some(10);
    engine.save_state(&st).unwrap();

    let crashed_probe = MockProbe(HealthSnapshot {
        ce_scale_healthy: true,
        ce_door_healthy: true,
        ce_os_shell_healthy: false,
    });
    let wd = ce_installer::ota::evaluate_watchdog_with_clock(
        &engine,
        &crashed_probe,
        5121,
        Some(131),
        "sim-boot-1",
    )
    .unwrap();
    assert_eq!(wd.verdict, WatchdogVerdict::RolledBackToLastKnownGood);
    assert_eq!(wd.state.active_slot, SlotId::A);
    assert_eq!(wd.state.state, SlotHealthState::RolledBack);

    // Verify GRUB env and symlink automatically reverted back to Slot A
    let grub_env = fs::read_to_string(engine.grub_slot_env_path()).unwrap();
    assert!(grub_env.contains("set ce_ota_slot=a"));
    assert!(grub_env.contains("set ce_ota_state=rolled-back"));
    assert_eq!(
        fs::read_link(root.join("opt/ce-os/slots/current")).unwrap(),
        Path::new("a")
    );

    // Also test capability-gated manual rollback
    let manual = engine
        .authorized_rollback(
            &cap,
            &[device.public_key_hex.clone()],
            &device.node_id,
            "operator safety test",
        )
        .unwrap();
    assert_eq!(manual.active_slot, SlotId::A);

    let _ = fs::remove_dir_all(&work);
}

#[test]
fn integration_ota_lan_first_peer_release_cache_avoids_duplicate_wan_download() {
    let work = tmp_dir("lan-cache");
    let wan_dir = work.join("wan-origin");
    let laptop1_root = work.join("laptop-1");
    let laptop2_root = work.join("laptop-2");
    fs::create_dir_all(&wan_dir).unwrap();
    fs::create_dir_all(&laptop1_root).unwrap();
    fs::create_dir_all(&laptop2_root).unwrap();

    let blob_path = wan_dir.join("ce-os-shop-50-bundle.squashfs");
    let blob = b"large-ce-os-squashfs-and-amdgpu-nvdriver-bundle-50-laptop-nairobi-shop";
    fs::write(&blob_path, blob).unwrap();

    let signer = SovereignIdentity::generate();
    let laptop1_id = SovereignIdentity::generate();
    let laptop2_id = SovereignIdentity::generate();
    let cap1 = laptop1_id.mint_install_capability(3600);
    let cap2 = laptop2_id.mint_install_capability(3600);

    let manifest = OtaReleaseManifest::sign_for_artifact(
        &signer.signing_key,
        OtaTier::FullOsLayer,
        "ce-os-squashfs-gpu",
        "2026.12.16",
        &blob_path,
        "http://127.0.0.1:1/ce-os-shop-50-bundle.squashfs",
        vec![],
    )
    .unwrap();

    // Laptop #1 fetches ONCE over WAN and populates its local release-cache
    let mut cache1 = LanReleaseCache::new(laptop1_root.join("var/cache/ce-os/release-cache"));
    cache1.wan_staging_dir = Some(wan_dir.clone());
    let engine1 = OtaEngine::new(laptop1_root.clone(), cache1.clone());
    let rep1 = engine1
        .apply_release(
            &manifest,
            &[signer.public_key_hex.clone()],
            &cap1,
            &[laptop1_id.public_key_hex.clone()],
            &laptop1_id.node_id,
        )
        .unwrap();
    assert!(matches!(rep1.fetch.source, FetchSource::WanOrigin(_)));
    assert_eq!(rep1.fetch.wan_bytes_downloaded, blob.len() as u64);

    // Laptop #1 serves its release-cache over real loopback TCP HTTP
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let peer_addr = listener.local_addr().unwrap().to_string();
    let serve_dir = cache1.local_cache_dir.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = stop.clone();
    let server_thread = thread::spawn(move || {
        let _ = serve_release_cache_http(listener, serve_dir, stop_bg);
    });

    // Laptop #2 has NO WAN access (`wan_staging_dir: None`) — MUST fetch from Laptop #1's LAN release-cache!
    let mut cache2 = LanReleaseCache::new(laptop2_root.join("var/cache/ce-os/release-cache"));
    cache2.lan_http_peers = vec![peer_addr.clone()];
    cache2.wan_staging_dir = None;
    let engine2 = OtaEngine::new(laptop2_root.clone(), cache2.clone());
    let rep2 = engine2
        .apply_release(
            &manifest,
            &[signer.public_key_hex.clone()],
            &cap2,
            &[laptop2_id.public_key_hex.clone()],
            &laptop2_id.node_id,
        )
        .unwrap();

    stop.store(true, Ordering::Relaxed);
    server_thread.join().unwrap();

    assert_eq!(rep2.fetch.source, FetchSource::LanPeerHttp(peer_addr));
    assert_eq!(rep2.fetch.wan_bytes_downloaded, 0);
    assert_eq!(rep2.fetch.lan_bytes_downloaded, blob.len() as u64);
    assert_eq!(rep2.fetch.sha256, manifest.sha256);
    // Laptop #2 now ALSO cached it locally so Laptops #3..#50 can pull from either #1 or #2!
    assert!(cache2.cache_path_for(&manifest.sha256).exists());

    let _ = fs::remove_dir_all(&work);
}
