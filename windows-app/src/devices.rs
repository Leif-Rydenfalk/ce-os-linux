//! Real `ce://devices` registration (`device.registry@1` compatible) + LAN UDP & Bluetooth peer discovery.
//!
//! Zero mock peers: every device entry is either the real local host, a verified LAN multicast
//! responder, a detected OS Bluetooth peer, or a persisted `ce://devices` registry record.

use crate::identity::{now_unix, write_file_atomic, NodeIdentity, SignedProof};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub const MULTICAST_DISCOVER_ADDR: &str = "239.255.77.77:5359";
pub const DISCOVER_PROBE_MAGIC: &[u8] = b"CE-OTA-DISCOVER/1";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BatteryInfo {
    pub pct: u8,
    pub charging: bool,
}

/// Canonical `device.registry@1` (`ce://devices`) DeviceRow representation.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceRow {
    pub device_id: String,
    pub name: String,
    pub class: String,
    pub os: String,
    pub arch: String,
    pub online: bool,
    pub battery: Option<BatteryInfo>,
    pub cpu_cores: usize,
    pub ram_total_mb: u64,
    pub clis: Vec<String>,
    pub cells_total: usize,
    pub public_key_hex: String,
    pub registered_at_unix: u64,
    pub transport: String,
    pub endpoint: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceRegistrationReceipt {
    pub device: DeviceRow,
    pub proof: SignedProof,
    pub synced_remote: bool,
    pub queued_offline: bool,
    pub status_note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeshPeer {
    pub peer_id: String,
    pub name: String,
    pub transport: String, // "lan-udp" | "bluetooth" | "ce-devices"
    pub address: String,
    pub os: String,
    pub online: bool,
    pub last_seen_unix: u64,
}

/// Strict `host:port` validator rejecting JSON blobs, shell metacharacters, whitespace, port 0.
pub fn parse_valid_host_port(raw: &str) -> Option<(String, u16)> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 260 {
        return None;
    }
    if s.bytes().any(|b| {
        b.is_ascii_control()
            || matches!(
                b,
                b' ' | b'\'' | b'"' | b';' | b'|' | b'&' | b'$' | b'`' | b'\\' | b'<' | b'>' | b'{' | b'}'
            )
    }) {
        return None;
    }
    let (host, port_str) = s.rsplit_once(':')?;
    let port: u16 = port_str.parse().ok()?;
    if port == 0 || host.is_empty() {
        return None;
    }
    let clean_host = host.trim_start_matches('[').trim_end_matches(']');
    if clean_host.parse::<IpAddr>().is_ok() {
        return Some((clean_host.to_string(), port));
    }
    if clean_host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
        && !clean_host.starts_with('-')
        && !clean_host.starts_with('.')
    {
        return Some((clean_host.to_string(), port));
    }
    None
}

pub fn probe_local_device(ident: &NodeIdentity, ram_total_mb: u64, battery: Option<BatteryInfo>) -> DeviceRow {
    let name = std::env::var("CE_NODE_NAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("COMPUTERNAME").ok().filter(|s| !s.trim().is_empty()))
        .or_else(|| std::env::var("HOSTNAME").ok().filter(|s| !s.trim().is_empty()))
        .or_else(|| {
            fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| ident.node_id.clone());

    let class = if battery.is_some() {
        "laptop".to_string()
    } else {
        "desktop".to_string()
    };

    let cpu_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);

    let clis = detect_installed_clis();
    let cells_dir = crate::theme::ce_net_home().join("cells");
    let cells_total = fs::read_dir(cells_dir)
        .map(|rd| rd.flatten().count())
        .unwrap_or(0);

    DeviceRow {
        device_id: ident.node_id.clone(),
        name,
        class,
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        online: true,
        battery,
        cpu_cores,
        ram_total_mb,
        clis,
        cells_total,
        public_key_hex: ident.public_key_hex.clone(),
        registered_at_unix: now_unix(),
        transport: "local".into(),
        endpoint: "ce://devices/self".into(),
    }
}

fn detect_installed_clis() -> Vec<String> {
    let candidates = [
        "winget", "docker", "wsl", "ollama", "claude", "codex", "gemini", "opencode", "ce",
    ];
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<PathBuf> = std::env::split_paths(&path_var).collect();
    let mut found = Vec::new();
    for name in candidates {
        let hit = dirs.iter().any(|d| {
            d.join(name).is_file() || d.join(format!("{name}.exe")).is_file() || d.join(format!("{name}.cmd")).is_file()
        });
        if hit {
            found.push(name.to_string());
        }
    }
    found
}

/// Registers this device into local durable `ce://devices` state and attempts signed remote
/// registration (`ce cell call device.registry Report` or HTTPS `CE_NET_DEVICES_URL`).
/// Never fails hard when offline: queues `pending-register.json` so village/USB joins complete cleanly.
pub fn register_device(
    ce_home: &Path,
    ident: &NodeIdentity,
    device: DeviceRow,
    allow_network: bool,
) -> Result<DeviceRegistrationReceipt, String> {
    let devices_dir = ce_home.join("devices");
    fs::create_dir_all(&devices_dir).map_err(|e| format!("create devices dir: {e}"))?;

    let payload_json = serde_json::to_string(&device)
        .map_err(|e| format!("serialize DeviceRow: {e}"))?;
    let proof = ident.sign_pop("ce://devices/register", &payload_json);

    let envelope = json!({
        "schema": "ce://devices/register@1",
        "device": device,
        "proof": proof,
    });
    let envelope_bytes = serde_json::to_string_pretty(&envelope).unwrap_or_default() + "\n";
    write_file_atomic(&devices_dir.join("self.json"), envelope_bytes.as_bytes(), false)?;

    let mut synced_remote = false;
    let mut status_note = "Registered locally in ~/.ce-net/devices/self.json (Ed25519 signed)".to_string();

    if allow_network {
        // 1. Try local `ce` node CLI if present (`ce cell call device.registry Report <json>`)
        if let Ok(out) = Command::new("ce")
            .args(["cell", "call", "device.registry", "Report", &payload_json])
            .output()
        {
            if out.status.success() {
                synced_remote = true;
                status_note = "Registered in local ce://devices (device.registry@1) + signed cache".into();
            }
        }

        // 2. Try configured HTTPS device registry endpoint (strictly HTTPS only!)
        if !synced_remote {
            let endpoint = std::env::var("CE_NET_DEVICES_URL")
                .unwrap_or_else(|_| "https://coms.ce-net.com/ce/call".to_string());
            if endpoint.starts_with("https://") {
                let agent = ureq::AgentBuilder::new()
                    .timeout_connect(Duration::from_secs(3))
                    .timeout_read(Duration::from_secs(4))
                    .build();
                let rpc = json!({
                    "cap": "ce://devices/register",
                    "op": "Report",
                    "device": device,
                    "proof": proof,
                });
                match agent.post(&endpoint).send_json(rpc) {
                    Ok(resp) if resp.status() < 300 => {
                        synced_remote = true;
                        status_note = format!("Synced to ce://devices gateway ({endpoint})");
                    }
                    Ok(resp) => {
                        status_note = format!(
                            "Signed locally; gateway returned HTTP {} (queued for sync)",
                            resp.status()
                        );
                    }
                    Err(_) => {
                        status_note = "Signed locally (offline — queued in pending-register.json for next sync)".into();
                    }
                }
            }
        }
    } else {
        status_note = "Offline mode: signed locally & queued for ce://devices sync".into();
    }

    let queued_offline = !synced_remote;
    if queued_offline {
        write_file_atomic(
            &devices_dir.join("pending-register.json"),
            envelope_bytes.as_bytes(),
            false,
        )?;
    } else {
        let _ = fs::remove_file(devices_dir.join("pending-register.json"));
    }

    Ok(DeviceRegistrationReceipt {
        device,
        proof,
        synced_remote,
        queued_offline,
        status_note,
    })
}

/// Discovers LAN peers via UDP multicast probe (`239.255.77.77:5359`), persisted peer cache,
/// and OS Bluetooth paired/connected devices. Returns zero fabricated peers.
pub fn discover_mesh_peers(ce_home: &Path, timeout_ms: u64) -> Vec<MeshPeer> {
    let mut by_key: BTreeMap<String, MeshPeer> = BTreeMap::new();
    let now = now_unix();

    // 1. Read persisted peers cache if present
    let cache_path = ce_home.join("devices").join("peers.json");
    if let Ok(raw) = fs::read_to_string(&cache_path) {
        if let Ok(list) = serde_json::from_str::<Vec<MeshPeer>>(&raw) {
            for p in list {
                by_key.insert(format!("{}:{}", p.transport, p.address), p);
            }
        }
    }

    // 2. Live LAN UDP multicast probe (`CE-OTA-DISCOVER/1`)
    if let Ok(sock) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) {
        let _ = sock.set_read_timeout(Some(Duration::from_millis(timeout_ms.clamp(80, 1000))));
        let _ = sock.set_multicast_ttl_v4(2);
        if let Ok(target) = MULTICAST_DISCOVER_ADDR.parse::<SocketAddr>() {
            let _ = sock.send_to(DISCOVER_PROBE_MAGIC, target);
            let mut buf = [0u8; 1024];
            let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms.clamp(80, 1000));
            while std::time::Instant::now() < deadline {
                match sock.recv_from(&mut buf) {
                    Ok((n, src)) => {
                        let txt = String::from_utf8_lossy(&buf[..n]).trim().to_string();
                        if let Some((h, p)) = extract_peer_hp(&txt, src) {
                            let addr = format!("{h}:{p}");
                            by_key.insert(
                                format!("lan-udp:{addr}"),
                                MeshPeer {
                                    peer_id: format!("lan-{}", h.replace('.', "-")),
                                    name: format!("LAN Peer {h}"),
                                    transport: "lan-udp".into(),
                                    address: addr,
                                    os: "ce-net-peer".into(),
                                    online: true,
                                    last_seen_unix: now,
                                },
                            );
                        }
                    }
                    Err(_) => break,
                }
            }
        }
    }

    // 3. Bluetooth peers (real OS query only — never fabricated)
    for bt in probe_bluetooth_peers(ce_home, now) {
        by_key.insert(format!("bluetooth:{}", bt.address), bt);
    }

    by_key.into_values().collect()
}

fn extract_peer_hp(reply: &str, src: SocketAddr) -> Option<(String, u16)> {
    if let Ok(v) = serde_json::from_str::<Value>(reply) {
        if let Some(ep) = v["endpoint"].as_str() {
            let stripped = ep.trim_start_matches("http://").trim_start_matches("https://");
            if let Some(hp) = parse_valid_host_port(stripped) {
                return Some(hp);
            }
        }
        if let Some(port) = v["port"].as_u64().and_then(|p| u16::try_from(p).ok()) {
            if port > 0 {
                return Some((src.ip().to_string(), port));
            }
        }
    }
    if let Some(rest) = reply.strip_prefix("CE-OTA-PEER ") {
        if let Some(hp) = parse_valid_host_port(rest.trim()) {
            return Some(hp);
        }
    }
    None
}

fn probe_bluetooth_peers(ce_home: &Path, now: u64) -> Vec<MeshPeer> {
    let mut peers = Vec::new();
    // Optional persisted ce-bt-mesh peers file
    let bt_file = ce_home.join("bt-peers.json");
    if let Ok(raw) = fs::read_to_string(&bt_file) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(arr) = v.as_array() {
                for item in arr {
                    let name = item["name"].as_str().unwrap_or("Bluetooth Peer").to_string();
                    let addr = item["address"].as_str().unwrap_or("").to_string();
                    if !addr.is_empty() {
                        peers.push(MeshPeer {
                            peer_id: format!("bt-{}", addr.replace(':', "")),
                            name,
                            transport: "bluetooth".into(),
                            address: addr,
                            os: "bt-mesh".into(),
                            online: item["connected"].as_bool().unwrap_or(false),
                            last_seen_unix: now,
                        });
                    }
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Ok(out) = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-PnpDevice -Class Bluetooth -Status OK -ErrorAction SilentlyContinue | Select-Object -First 8 FriendlyName,InstanceId | ConvertTo-Json -Compress",
            ])
            .output()
        {
            if out.status.success() {
                let raw = String::from_utf8_lossy(&out.stdout);
                if let Ok(v) = serde_json::from_str::<Value>(raw.trim()) {
                    let items: Vec<&Value> = match &v {
                        Value::Array(a) => a.iter().collect(),
                        Value::Object(_) => vec![&v],
                        _ => vec![],
                    };
                    for item in items {
                        let name = item["FriendlyName"].as_str().unwrap_or("").trim();
                        let id = item["InstanceId"].as_str().unwrap_or("").trim();
                        if !name.is_empty() && !id.is_empty() {
                            peers.push(MeshPeer {
                                peer_id: format!("bt-{}", id.chars().take(16).collect::<String>()),
                                name: name.to_string(),
                                transport: "bluetooth".into(),
                                address: id.to_string(),
                                os: "bluetooth-pnp".into(),
                                online: true,
                                last_seen_unix: now,
                            });
                        }
                    }
                }
            }
        }
    }

    peers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_port_guard_rejects_injections() {
        assert_eq!(parse_valid_host_port("10.0.0.5:8080"), Some(("10.0.0.5".into(), 8080)));
        assert_eq!(parse_valid_host_port("node1.local:5359"), Some(("node1.local".into(), 5359)));
        assert_eq!(parse_valid_host_port("10.0.0.5:0"), None);
        assert_eq!(parse_valid_host_port("10.0.0.5:70000"), None);
        assert_eq!(parse_valid_host_port("{\"a\":1}:80"), None);
        assert_eq!(parse_valid_host_port("127.0.0.1:80;rm -rf /"), None);
        assert_eq!(parse_valid_host_port("$(whoami):80"), None);
    }

    #[test]
    fn offline_device_registration_signs_and_persists_valid_pop() {
        let dir = std::env::temp_dir().join(format!("ce-win-dev-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let ident = NodeIdentity::ensure_in(&dir).expect("ident");
        let dev = probe_local_device(&ident, 16384, Some(BatteryInfo { pct: 84, charging: true }));
        let receipt = register_device(&dir, &ident, dev, false).expect("register");
        assert!(receipt.queued_offline);
        assert!(dir.join("devices/self.json").exists());
        assert!(dir.join("devices/pending-register.json").exists());

        let payload = serde_json::to_string(&receipt.device).unwrap();
        crate::identity::verify_pop(&receipt.proof, "ce://devices/register", &payload)
            .expect("registration PoP verifies");
        let _ = fs::remove_dir_all(&dir);
    }
}
