//! [neon] author: neon
//! Integration tests proving 100% backwards-compatible DUAL interoperability:
//! - `.cell` packages (`ce-dotcell` / `.cell/dna.json` / `ce-cell-runner`)
//! - Native Rust cells (`ce-wire` / `ce-door` / `cell.toml` / `ce-scale`)
//! - Dual packages shipping BOTH `.cell/dna.json` and `cell.toml`
//! co-operating seamlessly inside `ce-os-shell` under real Ed25519 `ce-cap` enforcement!

use ce_os_shell::cap::{CapabilityToken, SovereignIdentity};
use ce_os_shell::hud::{collect_hud_snapshot, DrainMode, apply_work_drain_with_cap};
use ce_os_shell::launcher::{CeLauncher, LaunchError, LaunchKind};
use ce_os_shell::mesh::{discover_cells, CellPackageFormat, MeshSnapshot, MeshSource, OwnerCeilingState};
use ce_os_shell::renderer::{encode_png_rgba, render_desktop_preview};
use ce_os_shell::skin::{SkinManager, DEFAULT_SKIN_ID};
use ce_os_shell::tokens::ObservatoryTokens;
use std::fs;
use std::path::PathBuf;

fn temp_workspace(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ce-os-dual-interop-{tag}-{}-{}",
        std::process::id(),
        rand::random::<u32>()
    ));
    fs::create_dir_all(&dir).expect("create temp test workspace");
    dir
}

#[test]
fn dotcell_packages_and_native_rust_cells_cooperate_in_ce_os_shell() {
    let root = temp_workspace("cells");

    // 1. Create a `.cell` package (ce-dotcell / .cell/dna.json / ce-cell-runner)
    let dotcell_dir = root.join("shop-storefront").join(".cell");
    fs::create_dir_all(&dotcell_dir).unwrap();
    fs::write(
        dotcell_dir.join("dna.json"),
        r#"{
  "schema": "ce-dot/dna@1",
  "id": "cell:shop.storefront@0.2.0",
  "name": "shop.storefront",
  "version": "0.2.0",
  "author": "neon",
  "runtime": "ce-cell-runner",
  "entrypoint": "storefront",
  "capabilities": ["shop.storefront"],
  "ops": [
    {
      "name": "publish",
      "capability": "shop.storefront",
      "summary": "Publish mom's electronics shop catalog over ce-scale",
      "needs_scope": "shop.storefront:publish"
    }
  ]
}"#,
    )
    .unwrap();

    // 2. Create a native Rust cell (ce-wire / ce-door / cell.toml)
    let rust_cell_dir = root.join("compute-ledger");
    fs::create_dir_all(&rust_cell_dir).unwrap();
    fs::write(
        rust_cell_dir.join("cell.toml"),
        r#"[cell]
api = "ce.compute.ledger"
name = "compute-ledger"
kind = "service"
crate = "compute-ledger"
args = ["serve"]
owner = "neon"
depends_on = ["net.scale"]

[stamp]
id = "cell:ce.compute.ledger"
version = "0.4.0"
owner = "neon"
"#,
    )
    .unwrap();

    // 3. Create a dual-interop cell shipping BOTH .cell/dna.json and cell.toml
    let dual_dir = root.join("school-tutor");
    fs::create_dir_all(dual_dir.join(".cell")).unwrap();
    fs::write(
        dual_dir.join(".cell").join("dna.json"),
        r#"{
  "schema": "ce-dot/dna@1",
  "id": "cell:school.tutor@1.0.0",
  "name": "school.tutor",
  "version": "1.0.0",
  "author": "neon",
  "runtime": "rust-native",
  "entrypoint": "school-tutor",
  "capabilities": ["school.tutor"],
  "ops": [
    {
      "name": "ask",
      "capability": "school.tutor",
      "summary": "Free offline/mesh AI coding & STEM tutor",
      "needs_scope": "school.tutor:ask"
    }
  ]
}"#,
    )
    .unwrap();
    fs::write(
        dual_dir.join("cell.toml"),
        r#"[cell]
api = "school.tutor"
name = "school-tutor"
kind = "service"
crate = "school-tutor"
owner = "neon"
"#,
    )
    .unwrap();

    // Discover ALL THREE formats in one pass
    let discovered = discover_cells(&[root.clone()]);
    assert_eq!(discovered.len(), 3, "must discover .cell, Rust cell, and dual cell");

    let dot = discovered
        .iter()
        .find(|c| c.api == "shop.storefront")
        .expect("found .cell package");
    assert_eq!(dot.format, CellPackageFormat::DotCell);
    assert_eq!(dot.author, "neon");

    let rust = discovered
        .iter()
        .find(|c| c.api == "ce.compute.ledger")
        .expect("found native Rust cell");
    assert_eq!(rust.format, CellPackageFormat::RustCell);
    assert_eq!(rust.author, "neon");

    let dual = discovered
        .iter()
        .find(|c| c.api == "school.tutor")
        .expect("found dual-interop cell");
    assert_eq!(dual.format, CellPackageFormat::DualInterop);

    // Register all discovered cells in CeLauncher and verify Ed25519 ce-cap gating for BOTH!
    let device = SovereignIdentity::ephemeral();
    let operator = SovereignIdentity::ephemeral();
    let gate = device.gate();
    let now = 1_800_000_000;

    let mut launcher = CeLauncher::new(device.node_id());
    launcher.register_cells(&discovered);

    // Unauthenticated launch of .cell package MUST be denied
    assert!(matches!(
        launcher.prepare_launch("ce://cell/shop.storefront", None, &gate, now),
        Err(LaunchError::CapabilityRequired { ref scope }) if scope == "shop.storefront:publish"
    ));

    // Unauthenticated launch of native Rust cell MUST be denied
    assert!(matches!(
        launcher.prepare_launch("ce://cell/ce.compute.ledger", None, &gate, now),
        Err(LaunchError::CapabilityRequired { ref scope }) if scope == "ce.compute.ledger:health"
    ));

    // Mint an attenuating Ed25519 capability chain covering BOTH the .cell op AND the Rust cell op!
    let root_cap = CapabilityToken::mint_root(
        device.signing_key(),
        &operator.verifying_key(),
        device.node_id(),
        vec![
            "shop.storefront:*".into(),
            "ce.compute.ledger:*".into(),
            "school.tutor:*".into(),
        ],
        now,
        3600,
    );
    let delegated = root_cap
        .delegate(
            operator.signing_key(),
            &operator.verifying_key(),
            device.node_id(),
            vec![
                "shop.storefront:publish".into(),
                "ce.compute.ledger:health".into(),
                "school.tutor:ask".into(),
            ],
            now,
            now + 600,
        )
        .expect("valid attenuated delegation");

    // 1. Dispatch `.cell` package via `ce-cell-runner`
    let dot_plan = launcher
        .prepare_launch("ce://cell/shop.storefront", Some(&delegated), &gate, now + 10)
        .expect(".cell package launch verified");
    assert_eq!(dot_plan.entry.kind, LaunchKind::DotCellPackage);
    assert_eq!(dot_plan.command[0], "ce-cell-runner");
    assert_eq!(dot_plan.verified_grant.as_ref().unwrap().chain_depth, 2);

    // 2. Dispatch native Rust cell via `ce cell call` (`ce-door` / `ce-wire`)
    let rust_plan = launcher
        .prepare_launch("ce://cell/ce.compute.ledger", Some(&delegated), &gate, now + 10)
        .expect("native Rust cell launch verified");
    assert_eq!(rust_plan.entry.kind, LaunchKind::RustNativeCell);
    assert_eq!(rust_plan.command[0], "ce");
    assert_eq!(rust_plan.command[1], "cell");
    assert_eq!(rust_plan.verified_grant.as_ref().unwrap().chain_depth, 2);

    // 3. Dispatch dual-interop cell cleanly
    let dual_plan = launcher
        .prepare_launch("ce://cell/school.tutor", Some(&delegated), &gate, now + 10)
        .expect("dual-interop cell launch verified");
    assert_eq!(dual_plan.entry.kind, LaunchKind::DualInteropCell);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn all_seven_skins_including_foreman_observatory_default_hot_switch_and_render_distinct_outputs() {
    let cfg_dir = temp_workspace("skins");
    let mgr = SkinManager::new(&cfg_dir);
    assert_eq!(SkinManager::default_skin_id(), "foreman-observatory");
    assert_eq!(DEFAULT_SKIN_ID, "foreman-observatory");
    let skins = mgr.list_skins().expect("list all 7 skins (foreman-observatory + 6)");
    assert_eq!(skins.len(), 7);

    let obs = mgr
        .get_skin("foreman-observatory")
        .expect("foreman-observatory built-in skin exists");
    ObservatoryTokens::canonical()
        .verify_skin_alignment(&obs)
        .expect("foreman-observatory aligns 1:1 with canonical tokens.css");

    let mesh = MeshSnapshot {
        source: MeshSource::Unavailable {
            reason: "integration-test".into(),
        },
        node_name: "nairobi-shop-01".into(),
        node_key: "nodekey:a485ec373f2c89f06eb98a4e48867738".into(),
        local_cgnat_ip: "100.127.88.112".into(),
        up: true,
        pqc_suite: "ML-KEM-768+X25519/ML-DSA-65+Ed25519".into(),
        networks_count: 4,
        peers_count: 9,
        peers: vec![],
        exit_nodes: vec![],
        selected_exit_node: Some("debian".into()),
        serves: vec![],
        ce_scale_cap_sock_reachable: false,
        ce_door_reachable: false,
        discovered_cells: vec![],
    };
    let ceiling = OwnerCeilingState::default();

    let mut rendered_pngs = Vec::new();
    for skin in &skins {
        let report = mgr.apply_skin(&skin.meta.id).expect("hot-switch skin");
        assert!(report.niri_kdl_path.exists());
        assert!(report.cosmic_ron_path.exists());
        assert!(report.layer_shell_css_path.exists());
        let fb = render_desktop_preview(skin, &mesh, &ceiling, 640, 360)
            .expect("render skin preview");
        let png = encode_png_rgba(fb.width, fb.height, &fb.pixels);
        assert_eq!(&png[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        rendered_pngs.push((skin.meta.id.clone(), png));
    }

    // Prove every single skin produces genuinely distinct rendered pixels!
    for i in 0..rendered_pngs.len() {
        for j in (i + 1)..rendered_pngs.len() {
            assert_ne!(
                rendered_pngs[i].1, rendered_pngs[j].1,
                "skins '{}' and '{}' must render visibly distinct desktops",
                rendered_pngs[i].0, rendered_pngs[j].0
            );
        }
    }

    let _ = fs::remove_dir_all(&cfg_dir);
}

#[test]
fn observatory_hud_collects_specs_market_and_enforces_cap_on_drain() {
    let cfg_dir = temp_workspace("hud");
    let id = SovereignIdentity::ephemeral();
    let gate = id.gate();
    let mesh = MeshSnapshot {
        source: MeshSource::Unavailable {
            reason: "integration-test".into(),
        },
        node_name: "foreman-ops-1".into(),
        node_key: id.node_id(),
        local_cgnat_ip: "100.82.174.122".into(),
        up: true,
        pqc_suite: "ML-KEM-768+X25519".into(),
        networks_count: 1,
        peers_count: 3,
        peers: vec![],
        exit_nodes: vec![],
        selected_exit_node: None,
        serves: vec![],
        ce_scale_cap_sock_reachable: false,
        ce_door_reachable: false,
        discovered_cells: vec![],
    };
    let ceiling = OwnerCeilingState::default();
    let snap = collect_hud_snapshot(&mesh, &ceiling, &id.node_id(), &cfg_dir);
    assert_eq!(snap.market.canonical_scheme, "ce://");
    assert!(snap.specs.cpu.cores >= 1);

    let now = 1_800_000_000;
    let cap = CapabilityToken::mint_root(
        id.signing_key(),
        &id.verifying_key(),
        id.node_id(),
        vec!["os.ceiling".into()],
        now,
        600,
    );
    let (_grant, drain) = apply_work_drain_with_cap(
        DrainMode::Paused,
        &cfg_dir,
        &id.node_id(),
        &cap,
        &gate,
        now + 5,
    )
    .expect("pause work on machines succeeds with os.ceiling cap");
    assert_eq!(drain.mode, DrainMode::Paused);
    assert!(!drain.accepting_external_tenants);

    let _ = fs::remove_dir_all(&cfg_dir);
}
