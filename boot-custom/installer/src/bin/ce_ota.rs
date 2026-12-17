//! [neon] author: neon
//! `ce-ota` CLI Entrypoint (`src/bin/ce_ota.rs`).
//!
//! Flash once with a USB stick, then remotely push signed updates forever:
//! - `ce-ota status [--target-root /]`
//! - `ce-ota sign-manifest --key <ed25519.key> --tier <cell-app|shell-fabric|full-os-layer> --component <name> --version <ver> --artifact <file> --wan-url <url> --out <manifest.json>`
//! - `ce-ota apply --manifest <m.json> --cap <cap.json> --signer-pk <hex> --cap-root-pk <hex> --node-id <id> [--target-root /] [--lan-peer host:port]... [--wan-root <dir>]`
//! - `ce-ota watchdog [--target-root /] [--force-now-unix <ts>] [--simulate-healthy | --simulate-unhealthy]`
//! - `ce-ota rollback --cap <cap.json> --cap-root-pk <hex> --node-id <id> [--target-root /] [--reason <msg>]`
//! - `ce-ota serve-cache --bind 0.0.0.0:0 --cache-dir /var/cache/ce-os/release-cache`

use anyhow::{anyhow, Context, Result};
use ce_installer::cap::{now_unix, CapabilityToken};
use ce_installer::ota::{
    bootstrap_device_ota_cap, detect_lan_ipv4, discover_lan_ota_cache_peers, evaluate_watchdog,
    load_signing_key_file, serve_release_cache_http, spawn_ota_cache_discovery_responder,
    HealthProbe, HealthSnapshot, LanReleaseCache, LiveSystemHealthProbe, OtaEngine,
    OtaReleaseManifest, OtaTier, OTA_DISCOVERY_MCAST_GROUP, OTA_DISCOVERY_MCAST_PORT,
};
use std::env;
use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

fn print_usage() {
    println!(
        "ce-ota 0.1.0 [neon] — ce-os Remote OTA Update Engine & 120s Rollback Watchdog\n\
         \n\
         USAGE:\n\
           ce-ota status [--target-root /]\n\
           ce-ota sign-manifest --key <ed25519.key> --tier <cell-app|shell-fabric|full-os-layer> \\\n\
                                --component <name> --version <ver> --artifact <file> \\\n\
                                [--wan-url <url>] [--reload <svc>]... --out <manifest.json>\n\
           ce-ota apply --manifest <m.json> --cap <cap.json> --signer-pk <hex> \\\n\
                        --cap-root-pk <hex> --node-id <id> [--target-root /] \\\n\
                        [--lan-peer host:port]... [--wan-root <dir>] [--allow-rollback]\n\
           ce-ota watchdog [--target-root /] [--force-now-unix <ts>] [--simulate-healthy | --simulate-unhealthy]\n\
           ce-ota rollback --cap <cap.json> --cap-root-pk <hex> --node-id <id> [--target-root /] [--reason <msg>]\n\
           ce-ota serve-cache --bind <0.0.0.0:0> --cache-dir <dir> [--registry-dir <dir>] [--advertise-ip <ip>]\n\
           ce-ota discover-peers [--timeout-ms 1200] [--registry-dir <dir>] [--probe-addr <ip:port>] [--include-self]\n\
           ce-ota bootstrap-cap [--identity-dir /etc/ce-os/identity]\n"
    );
}

fn next_arg(args: &[String], i: &mut usize, flag: &str) -> Result<String> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| anyhow!("missing value for {flag}"))
}

struct SimulatedProbe(bool);
impl HealthProbe for SimulatedProbe {
    fn check(&self) -> HealthSnapshot {
        HealthSnapshot {
            ce_scale_healthy: self.0,
            ce_door_healthy: self.0,
            ce_os_shell_healthy: self.0,
        }
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_usage();
        return Ok(());
    }

    match args[0].as_str() {
        "status" => {
            let mut target_root = PathBuf::from("/");
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--target-root" => {
                        target_root = PathBuf::from(next_arg(&args, &mut i, "--target-root")?)
                    }
                    other => return Err(anyhow!("unknown flag for status: {other}")),
                }
                i += 1;
            }
            let cache = LanReleaseCache::new(target_root.join("var/cache/ce-os/release-cache"));
            let engine = OtaEngine::new(target_root, cache);
            let state = engine.load_state()?;
            println!("{}", serde_json::to_string_pretty(&state)?);
        }

        "sign-manifest" => {
            let mut key_path: Option<PathBuf> = None;
            let mut tier_s: Option<String> = None;
            let mut component: Option<String> = None;
            let mut version: Option<String> = None;
            let mut artifact_path: Option<PathBuf> = None;
            let mut wan_url = String::new();
            let mut reload_services: Vec<String> = Vec::new();
            let mut out_path: Option<PathBuf> = None;

            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--key" => key_path = Some(PathBuf::from(next_arg(&args, &mut i, "--key")?)),
                    "--tier" => tier_s = Some(next_arg(&args, &mut i, "--tier")?),
                    "--component" => component = Some(next_arg(&args, &mut i, "--component")?),
                    "--version" => version = Some(next_arg(&args, &mut i, "--version")?),
                    "--artifact" => {
                        artifact_path = Some(PathBuf::from(next_arg(&args, &mut i, "--artifact")?))
                    }
                    "--wan-url" => wan_url = next_arg(&args, &mut i, "--wan-url")?,
                    "--reload" => reload_services.push(next_arg(&args, &mut i, "--reload")?),
                    "--out" => out_path = Some(PathBuf::from(next_arg(&args, &mut i, "--out")?)),
                    other => return Err(anyhow!("unknown flag for sign-manifest: {other}")),
                }
                i += 1;
            }

            let kp = key_path.ok_or_else(|| anyhow!("--key is required"))?;
            let tier = OtaTier::parse(&tier_s.ok_or_else(|| anyhow!("--tier is required"))?)?;
            let comp = component.ok_or_else(|| anyhow!("--component is required"))?;
            let ver = version.ok_or_else(|| anyhow!("--version is required"))?;
            let art = artifact_path.ok_or_else(|| anyhow!("--artifact is required"))?;
            let out = out_path.ok_or_else(|| anyhow!("--out is required"))?;

            if wan_url.is_empty() {
                wan_url = format!(
                    "https://releases.ce-net.com/{}/{}",
                    comp,
                    art.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "release.bin".to_string())
                );
            }

            let signing_key = load_signing_key_file(&kp)?;
            let manifest = OtaReleaseManifest::sign_for_artifact(
                &signing_key,
                tier,
                &comp,
                &ver,
                &art,
                &wan_url,
                reload_services,
            )?;
            fs::write(&out, serde_json::to_string_pretty(&manifest)?)?;
            println!(
                "[neon][ce-ota] Signed OTA release manifest -> {} (sha256={}, signer={})",
                out.display(),
                manifest.sha256,
                manifest.signer_pk_hex
            );
        }

        "apply" => {
            let mut manifest_path: Option<PathBuf> = None;
            let mut cap_path: Option<PathBuf> = None;
            let mut signer_pks: Vec<String> = Vec::new();
            let mut cap_root_pks: Vec<String> = Vec::new();
            let mut node_id: Option<String> = None;
            let mut target_root = PathBuf::from("/");
            let mut lan_peers: Vec<String> = Vec::new();
            let mut wan_root: Option<PathBuf> = None;
            let mut allow_rollback = false;

            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--manifest" => {
                        manifest_path = Some(PathBuf::from(next_arg(&args, &mut i, "--manifest")?))
                    }
                    "--cap" => cap_path = Some(PathBuf::from(next_arg(&args, &mut i, "--cap")?)),
                    "--signer-pk" => signer_pks.push(next_arg(&args, &mut i, "--signer-pk")?),
                    "--cap-root-pk" => cap_root_pks.push(next_arg(&args, &mut i, "--cap-root-pk")?),
                    "--node-id" => node_id = Some(next_arg(&args, &mut i, "--node-id")?),
                    "--target-root" => {
                        target_root = PathBuf::from(next_arg(&args, &mut i, "--target-root")?)
                    }
                    "--lan-peer" => lan_peers.push(next_arg(&args, &mut i, "--lan-peer")?),
                    "--wan-root" => {
                        wan_root = Some(PathBuf::from(next_arg(&args, &mut i, "--wan-root")?))
                    }
                    "--allow-rollback" => allow_rollback = true,
                    other => return Err(anyhow!("unknown flag for apply: {other}")),
                }
                i += 1;
            }

            let m_path = manifest_path.ok_or_else(|| anyhow!("--manifest is required"))?;
            let c_path = cap_path.ok_or_else(|| anyhow!("--cap is required"))?;
            let nid = node_id.ok_or_else(|| anyhow!("--node-id is required"))?;

            let manifest: OtaReleaseManifest = serde_json::from_str(&fs::read_to_string(&m_path)?)
                .with_context(|| format!("failed to parse {}", m_path.display()))?;
            let cap: CapabilityToken = serde_json::from_str(&fs::read_to_string(&c_path)?)
                .with_context(|| format!("failed to parse {}", c_path.display()))?;

            let mut cache = LanReleaseCache::new(target_root.join("var/cache/ce-os/release-cache"));
            cache.lan_http_peers = lan_peers;
            cache.wan_staging_dir = wan_root;

            let engine = OtaEngine::new(target_root, cache);
            let report = engine.apply_release_with_options(
                &manifest,
                &signer_pks,
                &cap,
                &cap_root_pks,
                &nid,
                allow_rollback,
            )?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }

        "watchdog" => {
            let mut target_root = PathBuf::from("/");
            let mut forced_now: Option<u64> = None;
            let mut sim: Option<bool> = None;
            let mut watch = false;
            let mut interval_secs: u64 = 15;

            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--target-root" => {
                        target_root = PathBuf::from(next_arg(&args, &mut i, "--target-root")?)
                    }
                    "--force-now-unix" => {
                        forced_now = Some(next_arg(&args, &mut i, "--force-now-unix")?.parse()?)
                    }
                    "--simulate-healthy" => sim = Some(true),
                    "--simulate-unhealthy" => sim = Some(false),
                    "--watch" => watch = true,
                    "--interval-secs" => {
                        interval_secs = next_arg(&args, &mut i, "--interval-secs")?
                            .parse::<u64>()?
                            .max(1);
                    }
                    other => return Err(anyhow!("unknown flag for watchdog: {other}")),
                }
                i += 1;
            }

            let cache = LanReleaseCache::new(target_root.join("var/cache/ce-os/release-cache"));
            let engine = OtaEngine::new(target_root.clone(), cache);
            loop {
                let now_ts = forced_now.unwrap_or_else(now_unix);
                let report = match sim {
                    Some(ok) => evaluate_watchdog(&engine, &SimulatedProbe(ok), now_ts)?,
                    None => evaluate_watchdog(&engine, &LiveSystemHealthProbe { root: target_root.clone() }, now_ts)?,
                };
                if !watch || report.verdict != ce_installer::ota::WatchdogVerdict::WaitingWithinDeadline {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                    break;
                }
                eprintln!(
                    "[ce-ota watchdog | neon] waiting-within-deadline ({}s/{}s), re-checking in {}s...",
                    report.elapsed_secs, report.deadline_secs, interval_secs
                );
                std::thread::sleep(std::time::Duration::from_secs(interval_secs));
            }
        }

        "rollback" => {
            let mut target_root = PathBuf::from("/");
            let mut cap_path: Option<PathBuf> = None;
            let mut cap_root_pks: Vec<String> = Vec::new();
            let mut node_id: Option<String> = None;
            let mut reason = "operator-initiated rollback".to_string();

            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--target-root" => {
                        target_root = PathBuf::from(next_arg(&args, &mut i, "--target-root")?)
                    }
                    "--cap" => cap_path = Some(PathBuf::from(next_arg(&args, &mut i, "--cap")?)),
                    "--cap-root-pk" => cap_root_pks.push(next_arg(&args, &mut i, "--cap-root-pk")?),
                    "--node-id" => node_id = Some(next_arg(&args, &mut i, "--node-id")?),
                    "--reason" => reason = next_arg(&args, &mut i, "--reason")?,
                    other => return Err(anyhow!("unknown flag for rollback: {other}")),
                }
                i += 1;
            }

            let c_path = cap_path.ok_or_else(|| anyhow!("--cap is required"))?;
            let nid = node_id.ok_or_else(|| anyhow!("--node-id is required"))?;
            let cap: CapabilityToken = serde_json::from_str(&fs::read_to_string(&c_path)?)?;
            let cache = LanReleaseCache::new(target_root.join("var/cache/ce-os/release-cache"));
            let engine = OtaEngine::new(target_root, cache);
            let state = engine.authorized_rollback(&cap, &cap_root_pks, &nid, &reason)?;
            println!("{}", serde_json::to_string_pretty(&state)?);
        }

        "bootstrap-cap" => {
            let mut identity_dir = PathBuf::from("/etc/ce-os/identity");
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--identity-dir" => {
                        identity_dir =
                            PathBuf::from(next_arg(&args, &mut i, "--identity-dir")?)
                    }
                    other => return Err(anyhow!("unknown flag for bootstrap-cap: {other}")),
                }
                i += 1;
            }
            let pub_id = bootstrap_device_ota_cap(&identity_dir)?;
            println!("{}", serde_json::to_string_pretty(&pub_id)?);
        }

        "serve-cache" => {
            let mut bind = std::env::var("CE_OTA_CACHE_BIND").unwrap_or_else(|_| "0.0.0.0:0".to_string());
            let mut cache_dir = PathBuf::from("/var/cache/ce-os/release-cache");
            let mut registry_dir = PathBuf::from(
                std::env::var("CE_CELL_REGISTRY_DIR")
                    .unwrap_or_else(|_| "/run/ce-os/cell-registry".to_string()),
            );
            let mut advertise_ip: Option<String> = None;
            let mut discovery_addr = format!("{OTA_DISCOVERY_MCAST_GROUP}:{OTA_DISCOVERY_MCAST_PORT}");
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--bind" => bind = next_arg(&args, &mut i, "--bind")?,
                    "--cache-dir" => {
                        cache_dir = PathBuf::from(next_arg(&args, &mut i, "--cache-dir")?)
                    }
                    "--registry-dir" => {
                        registry_dir = PathBuf::from(next_arg(&args, &mut i, "--registry-dir")?)
                    }
                    "--advertise-ip" => {
                        advertise_ip = Some(next_arg(&args, &mut i, "--advertise-ip")?)
                    }
                    "--discovery-addr" => {
                        discovery_addr = next_arg(&args, &mut i, "--discovery-addr")?
                    }
                    other => return Err(anyhow!("unknown flag for serve-cache: {other}")),
                }
                i += 1;
            }
            fs::create_dir_all(&cache_dir)?;
            let listener = TcpListener::bind(&bind)
                .with_context(|| format!("failed to bind release-cache mirror on {bind}"))?;
            let actual_addr = listener.local_addr()?;
            let actual_port = actual_addr.port();
            let lan_ip = advertise_ip.unwrap_or_else(detect_lan_ipv4);
            let node_id = fs::read_to_string("/etc/ce-os/identity/node-id")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "node:local-ota-cache".to_string());

            let _ = fs::create_dir_all(&registry_dir);
            let ann = serde_json::json!({
                "schema": "ce-cell-registry/v1",
                "capability": "ota.cache",
                "ce_uri": "ce://ota/cache",
                "endpoint": format!("http://{lan_ip}:{actual_port}"),
                "local_endpoint": format!("http://127.0.0.1:{actual_port}"),
                "lan_ip": lan_ip,
                "port": actual_port,
                "node_id": node_id,
                "pid": std::process::id(),
                "announced_unix": now_unix(),
                "cache_dir": cache_dir.display().to_string(),
            });
            let _ = fs::write(
                registry_dir.join("ota.cache.cell.json"),
                serde_json::to_string_pretty(&ann).unwrap_or_default(),
            );

            let stop = Arc::new(AtomicBool::new(false));
            let _disc = spawn_ota_cache_discovery_responder(
                actual_port,
                lan_ip.clone(),
                node_id,
                &discovery_addr,
                Arc::clone(&stop),
            );

            println!(
                "[neon][ce-ota] Serving LAN release-cache mirror on http://{}/release-cache/ (lan={}:{}, discovery={}, registry={}, cache={})",
                actual_addr,
                lan_ip,
                actual_port,
                discovery_addr,
                registry_dir.display(),
                cache_dir.display()
            );
            serve_release_cache_http(listener, cache_dir, stop)?;
        }

        "discover-peers" => {
            let mut timeout_ms: u64 = 1200;
            let mut registry_dir = PathBuf::from(
                std::env::var("CE_CELL_REGISTRY_DIR")
                    .unwrap_or_else(|_| "/run/ce-os/cell-registry".to_string()),
            );
            let mut probe_addr = format!("{OTA_DISCOVERY_MCAST_GROUP}:{OTA_DISCOVERY_MCAST_PORT}");
            let mut include_self = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--timeout-ms" => {
                        timeout_ms = next_arg(&args, &mut i, "--timeout-ms")?.parse()?
                    }
                    "--registry-dir" => {
                        registry_dir = PathBuf::from(next_arg(&args, &mut i, "--registry-dir")?)
                    }
                    "--probe-addr" => {
                        probe_addr = next_arg(&args, &mut i, "--probe-addr")?
                    }
                    "--include-self" => include_self = true,
                    other => return Err(anyhow!("unknown flag for discover-peers: {other}")),
                }
                i += 1;
            }
            let peers = discover_lan_ota_cache_peers(
                &registry_dir,
                &probe_addr,
                std::time::Duration::from_millis(timeout_ms.clamp(100, 10_000)),
                include_self,
            );
            for p in peers {
                println!("{p}");
            }
        }

        other => {
            print_usage();
            return Err(anyhow!("unknown subcommand '{other}'"));
        }
    }

    Ok(())
}
