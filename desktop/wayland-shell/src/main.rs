//! [neon] author: neon
//! CLI & Daemon entrypoint for `ce-os-shell` (Native Rust Wayland OS for `ce-net`).

use anyhow::{anyhow, Result};
use ce_os_shell::cap::{unix_now, CapabilityToken, SovereignIdentity};
use ce_os_shell::compositor::detect_compositor_backend;
use ce_os_shell::greeter::run_interactive_greeter;
use ce_os_shell::hud::{
    apply_work_drain_with_cap, collect_hud_snapshot, install_market_cell_with_cap, DrainMode,
};
use ce_os_shell::ipc::shell_control_socket_path;
use ce_os_shell::launcher::CeLauncher;
use ce_os_shell::mesh::{probe_live_mesh, CeilingUpdate, OwnerCeilingGuard};
use ce_os_shell::renderer::{render_desktop_preview, render_desktop_preview_with_hud};
use ce_os_shell::skin::{SkinManager, DEFAULT_SKIN_ID};
use ce_os_shell::surface::{compute_shell_geometry, ShmBufferDescriptor};
use ce_os_shell::tokens::ObservatoryTokens;
use serde_json::json;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        print_help();
        return Ok(());
    }

    match args[0].as_str() {
        "skin" => cmd_skin(&args[1..]),
        "tokens" => cmd_tokens(&args[1..]),
        "hud" => cmd_hud(&args[1..]),
        "render-preview" => cmd_render_preview(&args[1..]),
        "greeter" => cmd_greeter(&args[1..]),
        "compositor" => cmd_compositor(&args[1..]),
        "mesh" => cmd_mesh(&args[1..]),
        "launcher" => cmd_launcher(&args[1..]),
        "ceiling" => cmd_ceiling(&args[1..]),
        "cap" => cmd_cap(&args[1..]),
        "daemon" => cmd_daemon(&args[1..]),
        other => Err(anyhow!("unknown subcommand '{other}' (run `ce-os-shell --help`)")),
    }
}

fn print_help() {
    println!(
        "ce-os-shell v0.1.0 [author: neon] — Native Rust Wayland OS Shell for ce-net\n\
         \n\
         USAGE:\n\
           ce-os-shell skin <list|set <id>|cycle|render-config <id>>\n\
           ce-os-shell tokens <show|export --out <ce-os-observatory.json>>\n\
           ce-os-shell hud <snapshot|specs|market|work|drain --mode <active|draining|paused> --cap-file <token.json>|install-cell <ce://uri> --cap-file <token.json> [--dest <dir>]>\n\
           ce-os-shell render-preview [--skin <id>] --out <path.png|path.ppm> [--width 1280 --height 720]\n\
           ce-os-shell greeter [--socket <path>] [--skin <default-skin>]\n\
           ce-os-shell compositor <status|workspaces|windows|focus-workspace <idx>|close-window <id>>\n\
           ce-os-shell mesh <status|cells>\n\
           ce-os-shell launcher <list|search <q>|open <ce://uri> [--cap-file <token.json>]>\n\
           ce-os-shell ceiling <status|set [--cpu N] [--ram MB] [--temp C] [--ac-only true|false] [--pause true|false] --cap-file <token.json>>\n\
           ce-os-shell cap <identity|mint --scope <scope> --out <token.json> [--ttl 3600]|verify --cap-file <token.json> --scope <scope>>\n\
           ce-os-shell daemon [--skin <id>]\n"
    );
}

fn default_shell_dir() -> PathBuf {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("/tmp/ce-os-config"))
        .join("ce-os-shell")
}

fn load_identity() -> Result<SovereignIdentity> {
    let key_path = default_shell_dir().join("sovereign.key");
    Ok(SovereignIdentity::load_or_create(key_path)?)
}

fn flag_value(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find(|w| w[0] == name)
        .map(|w| w[1].clone())
}

fn cmd_skin(args: &[String]) -> Result<()> {
    let mgr = SkinManager::default_user();
    let sub = args.first().map(String::as_str).unwrap_or("list");
    match sub {
        "list" => {
            let active = mgr.active_skin_id();
            for skin in mgr.list_skins()? {
                let mark = if active.as_deref() == Some(skin.meta.id.as_str()) {
                    "*"
                } else {
                    " "
                };
                println!(
                    "{mark} {:16}  [{:11} | {:11}]  {}",
                    skin.meta.id,
                    skin.compositor.backend.as_str(),
                    skin.layout.chrome_style.as_str(),
                    skin.meta.tagline
                );
            }
            Ok(())
        }
        "set" => {
            let id = args
                .get(1)
                .ok_or_else(|| anyhow!("usage: ce-os-shell skin set <skin-id>"))?;
            let report = mgr.apply_skin(id)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(())
        }
        "cycle" => {
            let report = mgr.cycle_skin()?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(())
        }
        "render-config" => {
            let id = args
                .get(1)
                .ok_or_else(|| anyhow!("usage: ce-os-shell skin render-config <skin-id>"))?;
            let skin = mgr.get_skin(id)?;
            let configs = skin.render_all_configs()?;
            println!("{}", serde_json::to_string_pretty(&configs)?);
            Ok(())
        }
        other => Err(anyhow!("unknown skin subcommand '{other}'")),
    }
}

fn cmd_tokens(args: &[String]) -> Result<()> {
    let tokens = ObservatoryTokens::canonical();
    let sub = args.first().map(String::as_str).unwrap_or("show");
    match sub {
        "show" => {
            println!("{}", tokens.to_json_pretty()?);
            Ok(())
        }
        "export" => {
            let out = flag_value(args, "--out").ok_or_else(|| {
                anyhow!("usage: ce-os-shell tokens export --out <path/ce-os-observatory.json>")
            })?;
            tokens.export_json(&out)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "schema": tokens.schema,
                    "default_skin": tokens.default_skin,
                    "output": out,
                }))?
            );
            Ok(())
        }
        other => Err(anyhow!("unknown tokens subcommand '{other}'")),
    }
}

fn cmd_hud(args: &[String]) -> Result<()> {
    let id = load_identity()?;
    let gate = id.gate();
    let mesh = probe_live_mesh(&[]);
    let shell_dir = default_shell_dir();
    let guard = OwnerCeilingGuard::load_or_default(shell_dir.join("owner-ceiling.toml"), id.node_id());
    let snap = collect_hud_snapshot(&mesh, guard.state(), &id.node_id(), &shell_dir);

    let sub = args.first().map(String::as_str).unwrap_or("snapshot");
    match sub {
        "snapshot" => {
            println!("{}", serde_json::to_string_pretty(&snap)?);
            Ok(())
        }
        "specs" => {
            println!("{}", serde_json::to_string_pretty(&snap.specs)?);
            Ok(())
        }
        "market" => {
            println!("{}", serde_json::to_string_pretty(&snap.market)?);
            Ok(())
        }
        "work" => {
            println!("{}", serde_json::to_string_pretty(&snap.work)?);
            Ok(())
        }
        "drain" => {
            let mode_str = flag_value(args, "--mode").unwrap_or_else(|| "draining".to_string());
            let mode = match mode_str.to_ascii_lowercase().as_str() {
                "active" | "resume" => DrainMode::Active,
                "drain" | "draining" => DrainMode::Draining,
                "pause" | "paused" => DrainMode::Paused,
                other => return Err(anyhow!("invalid --mode '{other}' (expected active|draining|paused)")),
            };
            let cap_path = flag_value(args, "--cap-file").ok_or_else(|| {
                anyhow!("work pause/drain REQUIRES --cap-file <ed25519-ce-cap.json> (scope os.ceiling)")
            })?;
            let raw = fs::read_to_string(&cap_path)?;
            let token: CapabilityToken = serde_json::from_str(&raw)?;
            let (grant, drain) =
                apply_work_drain_with_cap(mode, &shell_dir, &id.node_id(), &token, &gate, unix_now())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "verified_grant": grant,
                    "drain_state": drain,
                }))?
            );
            Ok(())
        }
        "install-cell" => {
            let target = args
                .get(1)
                .ok_or_else(|| anyhow!("usage: ce-os-shell hud install-cell <ce://uri> --cap-file <token.json>"))?;
            let cap_path = flag_value(args, "--cap-file").ok_or_else(|| {
                anyhow!("1-click .cell install REQUIRES --cap-file <ed25519-ce-cap.json> (scope os.install)")
            })?;
            let raw = fs::read_to_string(&cap_path)?;
            let token: CapabilityToken = serde_json::from_str(&raw)?;
            let dest = flag_value(args, "--dest")
                .map(PathBuf::from)
                .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".ce/cells")))
                .unwrap_or_else(|| PathBuf::from("/tmp/ce-cells"));
            let receipt = install_market_cell_with_cap(
                target,
                &snap.market,
                &dest,
                &id.node_id(),
                &token,
                &gate,
                unix_now(),
            )?;
            println!("{}", serde_json::to_string_pretty(&receipt)?);
            Ok(())
        }
        other => Err(anyhow!("unknown hud subcommand '{other}'")),
    }
}

fn cmd_render_preview(args: &[String]) -> Result<()> {
    let skin_id = flag_value(args, "--skin").unwrap_or_else(|| DEFAULT_SKIN_ID.to_string());
    let out_path = flag_value(args, "--out")
        .ok_or_else(|| anyhow!("usage: ce-os-shell render-preview [--skin <id>] --out <path.png>"))?;
    let width: u32 = flag_value(args, "--width")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1280);
    let height: u32 = flag_value(args, "--height")
        .and_then(|s| s.parse().ok())
        .unwrap_or(720);

    let mgr = SkinManager::default_user();
    let skin = mgr.get_skin(&skin_id)?;
    let mesh = probe_live_mesh(&[]);
    let id = load_identity()?;
    let shell_dir = default_shell_dir();
    let guard = OwnerCeilingGuard::load_or_default(
        shell_dir.join("owner-ceiling.toml"),
        id.node_id(),
    );
    let hud = collect_hud_snapshot(&mesh, guard.state(), &id.node_id(), &shell_dir);

    let fb = render_desktop_preview_with_hud(&skin, &mesh, guard.state(), Some(&hud), width, height)?;
    let path = PathBuf::from(&out_path);
    if path.extension().and_then(|e| e.to_str()) == Some("ppm") {
        fb.write_ppm(&path)?;
    } else {
        fb.write_png(&path)?;
    }
    let meta = fs::metadata(&path)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "ok": true,
            "author": "neon",
            "skin": skin.meta.id,
            "compositor": skin.compositor.backend.as_str(),
            "chrome_style": skin.layout.chrome_style.as_str(),
            "dimensions": format!("{width}x{height}"),
            "output": path.display().to_string(),
            "bytes": meta.len(),
        }))?
    );
    Ok(())
}

fn cmd_greeter(args: &[String]) -> Result<()> {
    let id = load_identity()?;
    let mesh = probe_live_mesh(&[]);
    let sock_override = flag_value(args, "--socket").map(PathBuf::from);
    let default_skin = flag_value(args, "--skin").unwrap_or_else(|| DEFAULT_SKIN_ID.to_string());
    let mesh_summary = if mesh.up {
        format!("ONLINE ({} peers, {})", mesh.peers_count, mesh.local_cgnat_ip)
    } else {
        "OFFLINE (local sovereign controller ready)".to_string()
    };
    run_interactive_greeter(
        &id.short_node_id(),
        &mesh.node_name,
        &mesh_summary,
        &default_skin,
        sock_override.as_deref(),
    )
}

fn cmd_compositor(args: &[String]) -> Result<()> {
    let mgr = SkinManager::default_user();
    let active_id = mgr
        .active_skin_id()
        .unwrap_or_else(|| DEFAULT_SKIN_ID.to_string());
    let skin = mgr.get_skin(&active_id)?;
    let backend = detect_compositor_backend(&skin);

    let sub = args.first().map(String::as_str).unwrap_or("status");
    match sub {
        "status" => {
            let geom = compute_shell_geometry(&skin, 1280, 720);
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "backend": backend.backend_name(),
                    "connected": backend.is_connected(),
                    "active_skin": skin.meta.id,
                    "surfaces": geom.surfaces.len(),
                    "workspace_area": geom.workspace_area,
                }))?
            );
            Ok(())
        }
        "workspaces" => {
            let ws = backend.list_workspaces()?;
            println!("{}", serde_json::to_string_pretty(&ws)?);
            Ok(())
        }
        "windows" => {
            let wins = backend.list_windows()?;
            println!("{}", serde_json::to_string_pretty(&wins)?);
            Ok(())
        }
        "focus-workspace" => {
            let idx: u8 = args
                .get(1)
                .ok_or_else(|| anyhow!("missing workspace index"))?
                .parse()?;
            backend.focus_workspace(idx)?;
            println!("{{\"ok\":true,\"focused_workspace\":{idx}}}");
            Ok(())
        }
        "close-window" => {
            let wid: u64 = args
                .get(1)
                .ok_or_else(|| anyhow!("missing window id"))?
                .parse()?;
            backend.close_window(wid)?;
            println!("{{\"ok\":true,\"closed_window\":{wid}}}");
            Ok(())
        }
        other => Err(anyhow!("unknown compositor subcommand '{other}'")),
    }
}

fn cmd_mesh(args: &[String]) -> Result<()> {
    let snap = probe_live_mesh(&[]);
    let sub = args.first().map(String::as_str).unwrap_or("status");
    match sub {
        "status" => {
            println!("{}", serde_json::to_string_pretty(&snap)?);
            Ok(())
        }
        "cells" => {
            println!("{}", serde_json::to_string_pretty(&snap.discovered_cells)?);
            Ok(())
        }
        other => Err(anyhow!("unknown mesh subcommand '{other}'")),
    }
}

fn cmd_launcher(args: &[String]) -> Result<()> {
    let id = load_identity()?;
    let gate = id.gate();
    let mesh = probe_live_mesh(&[]);
    let mut launcher = CeLauncher::new(id.node_id());
    launcher.register_cells(&mesh.discovered_cells);
    launcher.scan_desktop_dirs(&[
        PathBuf::from("/usr/share/applications"),
        env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(".local/share/applications"))
            .unwrap_or_default(),
    ]);

    let sub = args.first().map(String::as_str).unwrap_or("list");
    match sub {
        "list" => {
            println!("{}", serde_json::to_string_pretty(launcher.entries())?);
            Ok(())
        }
        "search" => {
            let q = args.get(1).map(String::as_str).unwrap_or("");
            let matches = launcher.search(q);
            println!("{}", serde_json::to_string_pretty(&matches)?);
            Ok(())
        }
        "open" => {
            let target = args
                .get(1)
                .ok_or_else(|| anyhow!("usage: ce-os-shell launcher open <ce://uri>"))?;
            let token = if let Some(cap_path) = flag_value(args, "--cap-file") {
                let raw = fs::read_to_string(&cap_path)?;
                Some(serde_json::from_str::<CapabilityToken>(&raw)?)
            } else {
                None
            };
            let plan = launcher.prepare_launch(target, token.as_ref(), &gate, unix_now())?;
            println!("{}", serde_json::to_string_pretty(&plan)?);
            Ok(())
        }
        other => Err(anyhow!("unknown launcher subcommand '{other}'")),
    }
}

fn cmd_ceiling(args: &[String]) -> Result<()> {
    let id = load_identity()?;
    let gate = id.gate();
    let mut guard = OwnerCeilingGuard::load_or_default(
        default_shell_dir().join("owner-ceiling.toml"),
        id.node_id(),
    );

    let sub = args.first().map(String::as_str).unwrap_or("status");
    match sub {
        "status" => {
            println!("{}", serde_json::to_string_pretty(guard.state())?);
            Ok(())
        }
        "set" => {
            let cap_path = flag_value(args, "--cap-file").ok_or_else(|| {
                anyhow!("owner ceiling mutations REQUIRE --cap-file <ed25519-ce-cap.json>")
            })?;
            let raw = fs::read_to_string(&cap_path)?;
            let token: CapabilityToken = serde_json::from_str(&raw)?;
            let update = CeilingUpdate {
                ac_only: flag_value(args, "--ac-only").and_then(|v| v.parse().ok()),
                max_cpu_pct: flag_value(args, "--cpu").and_then(|v| v.parse().ok()),
                max_ram_mb: flag_value(args, "--ram").and_then(|v| v.parse().ok()),
                max_temp_c: flag_value(args, "--temp").and_then(|v| v.parse().ok()),
                compute_paused: flag_value(args, "--pause").and_then(|v| v.parse().ok()),
            };
            let grant = guard.apply_with_cap(update, &token, &gate, unix_now())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "verified_grant": grant,
                    "state": guard.state(),
                }))?
            );
            Ok(())
        }
        other => Err(anyhow!("unknown ceiling subcommand '{other}'")),
    }
}

fn cmd_cap(args: &[String]) -> Result<()> {
    let id = load_identity()?;
    let sub = args.first().map(String::as_str).unwrap_or("identity");
    match sub {
        "identity" => {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "author": "neon",
                    "node_id": id.node_id(),
                    "public_key_hex": id.public_key_hex(),
                    "key_path": id.path().display().to_string(),
                }))?
            );
            Ok(())
        }
        "mint" => {
            let scope = flag_value(args, "--scope").unwrap_or_else(|| "os.ceiling".to_string());
            let ttl: u64 = flag_value(args, "--ttl")
                .and_then(|s| s.parse().ok())
                .unwrap_or(3600);
            let token = id.mint_local_session_cap(vec![scope], ttl);
            let encoded = serde_json::to_string_pretty(&token)?;
            if let Some(out) = flag_value(args, "--out") {
                fs::write(&out, &encoded)?;
                println!("{{\"ok\":true,\"written\":\"{out}\"}}");
            } else {
                println!("{encoded}");
            }
            Ok(())
        }
        "verify" => {
            let cap_path = flag_value(args, "--cap-file")
                .ok_or_else(|| anyhow!("missing --cap-file <token.json>"))?;
            let scope = flag_value(args, "--scope")
                .ok_or_else(|| anyhow!("missing --scope <scope>"))?;
            let raw = fs::read_to_string(&cap_path)?;
            let token: CapabilityToken = serde_json::from_str(&raw)?;
            let gate = id.gate();
            let grant = gate.verify_action(&token, &scope, &id.node_id(), unix_now())?;
            println!("{}", serde_json::to_string_pretty(&grant)?);
            Ok(())
        }
        other => Err(anyhow!("unknown cap subcommand '{other}'")),
    }
}

fn cmd_daemon(args: &[String]) -> Result<()> {
    let mgr = SkinManager::default_user();
    let skin_id = flag_value(args, "--skin")
        .or_else(|| env::var("CE_OS_SKIN").ok())
        .or_else(|| mgr.active_skin_id())
        .unwrap_or_else(|| DEFAULT_SKIN_ID.to_string());

    let report = mgr.apply_skin(&skin_id)?;
    let skin = mgr.get_skin(&report.skin_id)?;
    let mesh = probe_live_mesh(&[]);
    let id = load_identity()?;
    let guard = OwnerCeilingGuard::load_or_default(
        default_shell_dir().join("owner-ceiling.toml"),
        id.node_id(),
    );

    // Render initial Wayland SHM frame to runtime dir so layer-shell/DRM consumers can map it immediately.
    let fb = render_desktop_preview(&skin, &mesh, guard.state(), 1280, 720)?;
    let shm_desc = ShmBufferDescriptor::argb8888(fb.width, fb.height);
    let sock_path = shell_control_socket_path();
    let shm_path = sock_path.with_extension("shm");
    let _ = shm_desc.write_argb8888_shm_file(&fb.pixels, &shm_path);

    let _ = fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path)?;
    eprintln!(
        "[ce-os-shell daemon | author: neon] listening on {} (skin={}, node={})",
        sock_path.display(),
        skin.meta.id,
        id.short_node_id()
    );

    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        if reader.read_line(&mut line).is_ok() {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) {
                if val.get("cmd").and_then(|c| c.as_str()) == Some("reload_skin") {
                    if let Some(new_id) = val.get("skin_id").and_then(|s| s.as_str()) {
                        if let Ok(new_skin) = mgr.get_skin(new_id) {
                            let fresh_mesh = probe_live_mesh(&[]);
                            if let Ok(new_fb) = render_desktop_preview(
                                &new_skin,
                                &fresh_mesh,
                                guard.state(),
                                1280,
                                720,
                            ) {
                                let _ = shm_desc.write_argb8888_shm_file(&new_fb.pixels, &shm_path);
                                eprintln!(
                                    "[ce-os-shell daemon] hot-reloaded skin '{}' with zero restart",
                                    new_skin.meta.id
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}
