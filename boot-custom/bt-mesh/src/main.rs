//! `ce-bt-mesh` — Pure-Rust `ce-scale` Bluetooth Mesh Transport & `ce://site/<slug>` Host.
//! Capability: `net.bluetooth.mesh` (`ce://bt/mesh`), UUID `ce5ca1e0-0001-4000-8000-00805f9b34fb`.
//!
//! Speaks BOTH:
//!   1. `CEBT1` binary-framed Bluetooth RFCOMM/BNEP request/response protocol (4-byte magic `CEBT`,
//!      u32 BE JSON header length, u32 BE body length, UTF-8 JSON header, raw body bytes) for
//!      fetching `ce://site/<slug>[/<path>]` over Bluetooth PAN / RFCOMM / framed bridge.
//!   2. Standard HTTP/1.1 on the same ephemeral socket so local `ce-net-browser` and `ce-resolve`
//!      work seamlessly with ZERO raw-IP `ce://web/<ip>:<port>` links.
//!
//! Commands:
//!   ce-bt-mesh status [--json]
//!   ce-bt-mesh host <dir> --name <slug> [--title <t>] [--bind 127.0.0.1:0] [--background] [--json]
//!   ce-bt-mesh fetch <ce://site/slug> [--bridge host:port]
//!   ce-bt-mesh serve [--sites-dir <dir>] [--bind 127.0.0.1:0]

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub const BT_SERVICE_UUID: &str = "ce5ca1e0-0001-4000-8000-00805f9b34fb";
pub const BLE_GATT_SERVICE_UUID: &str = "ce5ca1e0-0002-4000-8000-00805f9b34fb";
pub const BT_RFCOMM_CHANNEL: u8 = 17;
pub const BT_TETHER_RFCOMM_CHANNEL: u8 = 7;
pub const CEBT_MAGIC: &[u8; 4] = b"CEBT";
const MAX_BEACON_CACHE: usize = 256;
const MAX_BEACON_BODY_BYTES: usize = 16_384;
const MAX_CONCURRENT_CONNS: usize = 128;

struct ConnGuard(Arc<AtomicUsize>);
impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Native Linux `AF_BLUETOOTH` RFCOMM listener (replaces deprecated single-shot `rfcomm + socat`).
#[cfg(target_os = "linux")]
mod rfcomm_native {
    use std::io::{self, Read, Write};
    use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};

    const AF_BLUETOOTH: i32 = 31;
    const SOCK_STREAM: i32 = 1;
    const BTPROTO_RFCOMM: i32 = 3;
    const SOL_SOCKET: i32 = 1;
    const SO_REUSEADDR: i32 = 2;
    const SO_RCVTIMEO: i32 = 20;
    const SO_SNDTIMEO: i32 = 21;
    const F_SETFD: i32 = 2;
    const FD_CLOEXEC: i32 = 1;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct TimeVal {
        tv_sec: isize,
        tv_usec: isize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SockAddrRc {
        rc_family: u16,
        rc_bdaddr: [u8; 6],
        rc_channel: u8,
    }

    extern "C" {
        fn socket(domain: i32, ty: i32, protocol: i32) -> i32;
        fn bind(fd: i32, addr: *const core::ffi::c_void, len: u32) -> i32;
        fn listen(fd: i32, backlog: i32) -> i32;
        fn accept(fd: i32, addr: *mut core::ffi::c_void, len: *mut u32) -> i32;
        fn setsockopt(fd: i32, level: i32, name: i32, val: *const core::ffi::c_void, len: u32) -> i32;
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        fn read(fd: i32, buf: *mut core::ffi::c_void, count: usize) -> isize;
        fn write(fd: i32, buf: *const core::ffi::c_void, count: usize) -> isize;
        fn close(fd: i32) -> i32;
    }

    pub struct RfcommStream(OwnedFd);

    impl RfcommStream {
        pub fn set_timeouts(&self, dur: std::time::Duration) {
            let tv = TimeVal {
                tv_sec: dur.as_secs() as isize,
                tv_usec: dur.subsec_micros() as isize,
            };
            unsafe {
                let _ = setsockopt(
                    self.0.as_raw_fd(),
                    SOL_SOCKET,
                    SO_RCVTIMEO,
                    (&tv as *const TimeVal).cast(),
                    core::mem::size_of::<TimeVal>() as u32,
                );
                let _ = setsockopt(
                    self.0.as_raw_fd(),
                    SOL_SOCKET,
                    SO_SNDTIMEO,
                    (&tv as *const TimeVal).cast(),
                    core::mem::size_of::<TimeVal>() as u32,
                );
            }
        }
    }

    impl Read for RfcommStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = unsafe { read(self.0.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(n as usize)
            }
        }
    }

    impl Write for RfcommStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let n = unsafe { write(self.0.as_raw_fd(), buf.as_ptr().cast(), buf.len()) };
            if n < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(n as usize)
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    pub struct RfcommListener(OwnedFd);

    impl RfcommListener {
        pub fn bind(channel: u8) -> io::Result<Self> {
            unsafe {
                let fd = socket(AF_BLUETOOTH, SOCK_STREAM, BTPROTO_RFCOMM);
                if fd < 0 {
                    return Err(io::Error::last_os_error());
                }
                let _ = fcntl(fd, F_SETFD, FD_CLOEXEC);
                let one: i32 = 1;
                let _ = setsockopt(
                    fd,
                    SOL_SOCKET,
                    SO_REUSEADDR,
                    (&one as *const i32).cast(),
                    core::mem::size_of::<i32>() as u32,
                );
                let sa = SockAddrRc {
                    rc_family: AF_BLUETOOTH as u16,
                    rc_bdaddr: [0; 6],
                    rc_channel: channel,
                };
                if bind(fd, (&sa as *const SockAddrRc).cast(), core::mem::size_of::<SockAddrRc>() as u32) < 0 {
                    let err = io::Error::last_os_error();
                    close(fd);
                    return Err(err);
                }
                if listen(fd, 16) < 0 {
                    let err = io::Error::last_os_error();
                    close(fd);
                    return Err(err);
                }
                Ok(Self(OwnedFd::from_raw_fd(fd)))
            }
        }

        pub fn accept(&self) -> io::Result<RfcommStream> {
            unsafe {
                let mut peer = SockAddrRc { rc_family: 0, rc_bdaddr: [0; 6], rc_channel: 0 };
                let mut len = core::mem::size_of::<SockAddrRc>() as u32;
                let cfd = accept(self.0.as_raw_fd(), (&mut peer as *mut SockAddrRc).cast(), &mut len);
                if cfd < 0 {
                    return Err(io::Error::last_os_error());
                }
                let _ = fcntl(cfd, F_SETFD, FD_CLOEXEC);
                Ok(RfcommStream(OwnedFd::from_raw_fd(cfd)))
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BtAdapterInfo {
    pub hardware_present: bool,
    pub hci_name: String,
    pub bt_mac: String,
    pub bnep_ip: Option<String>,
    pub paired_peers: Vec<String>,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn reg_dir() -> PathBuf {
    env::var("CE_CELL_REGISTRY_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/run/ce-os/cell-registry"))
}

fn bt_sites_root() -> PathBuf {
    env::var("CE_BT_SITES_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/run/ce-os/bt-sites"))
}

fn hostname() -> String {
    fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "ce-os-node".to_string())
}

pub fn validate_slug(slug: &str) -> Result<String, String> {
    let s = slug.trim().to_ascii_lowercase();
    if s.is_empty() || s.len() > 48 {
        return Err("slug must be 1..48 chars".into());
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        || s.starts_with('-')
        || s.ends_with('-')
    {
        return Err(format!("invalid site slug '{slug}' (use lowercase a-z, 0-9, hyphens)"));
    }
    Ok(s)
}

pub fn probe_bluetooth_adapter() -> BtAdapterInfo {
    let mut hci_name = String::new();
    let mut bt_mac = String::new();
    let mut hardware_present = false;

    if let Ok(rd) = fs::read_dir("/sys/class/bluetooth") {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name.starts_with("hci") {
                hci_name = name;
                if let Ok(addr) = fs::read_to_string(ent.path().join("address")) {
                    bt_mac = addr.trim().to_ascii_uppercase();
                }
                hardware_present = true;
                break;
            }
        }
    }

    let mut paired_peers = Vec::new();
    if hardware_present {
        if let Ok(out) = Command::new("bluetoothctl").args(["devices"]).output() {
            if out.status.success() {
                for line in String::from_utf8_lossy(&out.stdout).lines() {
                    if let Some(rest) = line.strip_prefix("Device ") {
                        paired_peers.push(rest.trim().to_string());
                    }
                }
            }
        }
    }

    let mut bnep_ip = None;
    if let Ok(out) = Command::new("ip").args(["-4", "-o", "addr", "show", "dev", "bnep0"]).output() {
        if out.status.success() {
            let txt = String::from_utf8_lossy(&out.stdout);
            for tok in txt.split_whitespace() {
                if tok.contains('/') && tok.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                    bnep_ip = tok.split('/').next().map(String::from);
                    break;
                }
            }
        }
    }

    if bt_mac.is_empty() {
        bt_mac = env::var("CE_BT_VIRTUAL_MAC").unwrap_or_else(|_| "virtual-no-hci".into());
    }

    BtAdapterInfo {
        hardware_present,
        hci_name: if hci_name.is_empty() { "ce-bt-virtual0".into() } else { hci_name },
        bt_mac,
        bnep_ip,
        paired_peers,
    }
}

fn advertise_bluez_sdp_best_effort() {
    // Best-effort BlueZ discoverable + SDP RFCOMM registration when physical BlueZ is running
    let _ = Command::new("bluetoothctl")
        .args(["discoverable", "on"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = Command::new("sdptool")
        .args(["add", &format!("--channel={BT_RFCOMM_CHANNEL}"), "SP"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(usize, u64), String> {
    fs::create_dir_all(dst).map_err(|e| format!("mkdir {}: {e}", dst.display()))?;
    let mut files = 0usize;
    let mut bytes = 0u64;
    let rd = fs::read_dir(src).map_err(|e| format!("readdir {}: {e}", src.display()))?;
    for ent in rd.flatten() {
        let p = ent.path();
        let name = ent.file_name();
        let name_s = name.to_string_lossy();
        if name_s.starts_with('.') && name_s != ".cell" {
            continue;
        }
        // Reject symlinks to prevent arbitrary host file disclosure when hosting a directory!
        let meta = fs::symlink_metadata(&p)
            .map_err(|e| format!("lstat {}: {e}", p.display()))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let target = dst.join(&name);
        if meta.is_dir() {
            let (f, b) = copy_dir_recursive(&p, &target)?;
            files += f;
            bytes += b;
        } else if meta.is_file() {
            let n = fs::copy(&p, &target)
                .map_err(|e| format!("copy {} -> {}: {e}", p.display(), target.display()))?;
            files += 1;
            bytes += n;
        }
    }
    Ok((files, bytes))
}

fn safe_rel_path(req_path: &str) -> Option<PathBuf> {
    let trimmed = req_path.trim_start_matches('/');
    let mut out = PathBuf::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(c) => out.push(c),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out)
}

fn content_type_for(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

pub fn write_cebt_frame(stream: &mut impl Write, header: &Value, body: &[u8]) -> Result<(), String> {
    let hdr_bytes = serde_json::to_vec(header).map_err(|e| e.to_string())?;
    stream.write_all(CEBT_MAGIC).map_err(|e| e.to_string())?;
    stream
        .write_all(&(hdr_bytes.len() as u32).to_be_bytes())
        .map_err(|e| e.to_string())?;
    stream
        .write_all(&(body.len() as u32).to_be_bytes())
        .map_err(|e| e.to_string())?;
    stream.write_all(&hdr_bytes).map_err(|e| e.to_string())?;
    stream.write_all(body).map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())?;
    Ok(())
}

pub fn read_cebt_frame(stream: &mut impl Read) -> Result<(Value, Vec<u8>), String> {
    let mut magic = [0u8; 4];
    stream.read_exact(&mut magic).map_err(|e| format!("read magic: {e}"))?;
    if &magic != CEBT_MAGIC {
        return Err("invalid CEBT frame magic".into());
    }
    read_cebt_frame_after_magic(stream)
}

fn read_cebt_frame_after_magic(stream: &mut impl Read) -> Result<(Value, Vec<u8>), String> {
    let mut lens = [0u8; 8];
    stream.read_exact(&mut lens).map_err(|e| format!("read lengths: {e}"))?;
    let hdr_len = u32::from_be_bytes([lens[0], lens[1], lens[2], lens[3]]) as usize;
    let body_len = u32::from_be_bytes([lens[4], lens[5], lens[6], lens[7]]) as usize;
    if hdr_len > 65_536 || body_len > 16 * 1024 * 1024 {
        return Err("CEBT frame exceeds bounds".into());
    }
    let mut hdr_buf = vec![0u8; hdr_len];
    stream.read_exact(&mut hdr_buf).map_err(|e| format!("read header: {e}"))?;
    let mut body_buf = vec![0u8; body_len];
    if body_len > 0 {
        stream.read_exact(&mut body_buf).map_err(|e| format!("read body: {e}"))?;
    }
    let hdr: Value = serde_json::from_slice(&hdr_buf).map_err(|e| format!("parse header: {e}"))?;
    Ok((hdr, body_buf))
}

fn resolve_site_file(sites_root: &Path, slug: &str, rel_path: &str) -> Result<(PathBuf, Vec<u8>, &'static str), (u16, String)> {
    let clean_slug = validate_slug(slug).map_err(|e| (400, e))?;
    let site_dir = sites_root.join(&clean_slug);
    if !site_dir.is_dir() {
        return Err((404, format!("site ce://site/{clean_slug} not hosted on ce-bt-mesh")));
    }
    let rel = safe_rel_path(rel_path).ok_or((400, "invalid path".to_string()))?;
    let mut cand = if rel.as_os_str().is_empty() {
        site_dir.join("index.html")
    } else {
        site_dir.join(&rel)
    };
    if cand.is_dir() {
        cand = cand.join("index.html");
    }
    if !cand.is_file() {
        return Err((404, format!("file not found in ce://site/{clean_slug}")));
    }
    // Enforce canonical path containment inside site_dir (prevents symlink escape!)
    let site_canon = fs::canonicalize(&site_dir).map_err(|e| (500, e.to_string()))?;
    let cand_canon = fs::canonicalize(&cand).map_err(|e| (404, e.to_string()))?;
    if !cand_canon.starts_with(&site_canon) {
        return Err((403, "path escapes hosted site root".to_string()));
    }
    let data = fs::read(&cand_canon).map_err(|e| (500, e.to_string()))?;
    let ct = content_type_for(&cand_canon);
    Ok((cand_canon, data, ct))
}

fn list_hosted_sites(sites_root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(sites_root) {
        for ent in rd.flatten() {
            if ent.path().is_dir() {
                if let Some(s) = ent.file_name().to_str() {
                    if validate_slug(s).is_ok() {
                        out.push(format!("ce://site/{s}"));
                    }
                }
            }
        }
    }
    out.sort();
    out
}

fn is_valid_hex_len(s: &str, expected_len: usize) -> bool {
    s.len() == expected_len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn handle_stream<S: Read + Write>(
    mut stream: S,
    sites_root: Arc<PathBuf>,
    bt_info: Arc<BtAdapterInfo>,
    peer_beacons: Arc<Mutex<Vec<Value>>>,
) {
    let mut peek = [0u8; 4];
    if stream.read_exact(&mut peek).is_err() {
        return;
    }

    if &peek == CEBT_MAGIC {
        // Native CEBT1 framed Bluetooth transport request
        let Ok((req_hdr, req_body)) = read_cebt_frame_after_magic(&mut stream) else {
            return;
        };
        let op = req_hdr["op"].as_str().unwrap_or("get");
        if op == "beacon" {
            if req_body.len() > MAX_BEACON_BODY_BYTES {
                let hdr = json!({"status": 413, "error": "beacon_too_large"});
                let _ = write_cebt_frame(&mut stream, &hdr, b"beacon body exceeds 16 KiB");
                return;
            }
            let parsed_beacon: Value = match serde_json::from_slice::<Value>(&req_body) {
                Ok(v) if v.is_object() => v,
                _ => {
                    let hdr = json!({"status": 400, "error": "invalid_beacon_json"});
                    let _ = write_cebt_frame(&mut stream, &hdr, b"invalid ce-scale beacon JSON");
                    return;
                }
            };
            let node_name = parsed_beacon["node_name"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
            let pk_hex = parsed_beacon["ed25519_pk_hex"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let sig_hex = parsed_beacon["sig_hex"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if node_name.is_empty()
                || node_name.len() > 128
                || !is_valid_hex_len(&pk_hex, 64)
                || !is_valid_hex_len(&sig_hex, 128)
            {
                let hdr = json!({"status": 400, "error": "beacon_requires_signed_ed25519_fields"});
                let _ = write_cebt_frame(
                    &mut stream,
                    &hdr,
                    b"beacon requires valid node_name, 64-hex ed25519_pk_hex, and 128-hex sig_hex",
                );
                return;
            }
            // Key cache strictly by (node_name, ed25519_pk_hex): NEVER allow an attacker with a
            // different key to overwrite an existing node_name's beacon entry!
            let peers_snapshot = if let Ok(mut cache) = peer_beacons.lock() {
                if let Some(slot) = cache.iter_mut().find(|p| {
                    p["node_name"].as_str() == Some(node_name.as_str())
                        && p["ed25519_pk_hex"]
                            .as_str()
                            .map(|k| k.eq_ignore_ascii_case(&pk_hex))
                            .unwrap_or(false)
                }) {
                    *slot = parsed_beacon;
                } else {
                    if cache.len() >= MAX_BEACON_CACHE {
                        cache.remove(0);
                    }
                    cache.push(parsed_beacon);
                }
                cache.clone()
            } else {
                Vec::new()
            };
            // Persist Bluetooth peer beacons atomically so ce-devices & ce-device-heartbeat surface BT-only laptops in ce://devices!
            let bt_beacons_path = PathBuf::from(
                env::var("CE_BT_BEACONS_PATH").unwrap_or_else(|_| "/run/ce-os/bt-peer-beacons.json".into()),
            );
            if let Some(parent) = bt_beacons_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let tmp_path = bt_beacons_path.with_extension(format!("json.{}.{}.tmp", std::process::id(), seq));
            if let Ok(raw) = serde_json::to_string_pretty(&json!({
                "updated_unix": now_unix(),
                "host": hostname(),
                "peers": peers_snapshot,
            })) {
                if fs::write(&tmp_path, raw + "\n").is_ok() {
                    let _ = fs::rename(&tmp_path, &bt_beacons_path);
                }
            }
            let body = serde_json::to_vec(&json!({
                "ok": true,
                "protocol": "CEBT1",
                "transport": "ce-scale-bluetooth",
                "bt_service_uuid": BT_SERVICE_UUID,
                "ble_gatt_service_uuid": BLE_GATT_SERVICE_UUID,
                "bt_rfcomm_channel": BT_RFCOMM_CHANNEL,
                "bt_tether_channel": BT_TETHER_RFCOMM_CHANNEL,
                "bt_mac": bt_info.bt_mac,
                "host": hostname(),
                "sites": list_hosted_sites(&sites_root),
                "peers": peers_snapshot,
            }))
            .unwrap_or_default();
            let resp_hdr = json!({
                "status": 200,
                "content_type": "application/json",
                "transport": "ce-scale-bluetooth",
                "bt_mac": bt_info.bt_mac,
                "bt_service_uuid": BT_SERVICE_UUID,
                "bt_tether_channel": BT_TETHER_RFCOMM_CHANNEL,
            });
            let _ = write_cebt_frame(&mut stream, &resp_hdr, &body);
            return;
        }
        if op == "peers" {
            let peers_snapshot = peer_beacons.lock().map(|c| c.clone()).unwrap_or_default();
            let body = serde_json::to_vec(&json!({
                "ok": true,
                "protocol": "CEBT1",
                "bt_service_uuid": BT_SERVICE_UUID,
                "ble_gatt_service_uuid": BLE_GATT_SERVICE_UUID,
                "bt_rfcomm_channel": BT_RFCOMM_CHANNEL,
                "bt_tether_channel": BT_TETHER_RFCOMM_CHANNEL,
                "bt_mac": bt_info.bt_mac,
                "peer_count": peers_snapshot.len(),
                "peers": peers_snapshot,
            }))
            .unwrap_or_default();
            let resp_hdr = json!({
                "status": 200,
                "content_type": "application/json",
                "transport": "ce-scale-bluetooth",
            });
            let _ = write_cebt_frame(&mut stream, &resp_hdr, &body);
            return;
        }
        if op == "list" || op == "health" {
            let body = serde_json::to_vec(&json!({
                "ok": true,
                "protocol": "CEBT1",
                "transport": "ce-scale-bluetooth",
                "bt_service_uuid": BT_SERVICE_UUID,
                "bt_rfcomm_channel": BT_RFCOMM_CHANNEL,
                "bt_mac": bt_info.bt_mac,
                "host": hostname(),
                "sites": list_hosted_sites(&sites_root),
            }))
            .unwrap_or_default();
            let resp_hdr = json!({
                "status": 200,
                "content_type": "application/json",
                "transport": "ce-scale-bluetooth",
                "bt_mac": bt_info.bt_mac,
                "bt_service_uuid": BT_SERVICE_UUID,
            });
            let _ = write_cebt_frame(&mut stream, &resp_hdr, &body);
            return;
        }
        let uri = req_hdr["ce_uri"].as_str().unwrap_or("");
        if uri.starts_with("ce://web/") {
            let msg = b"REFUSED raw-IP ce://web/ link; use canonical ce://site/<slug>";
            let hdr = json!({"status": 400, "error": "raw_ip_refused"});
            let _ = write_cebt_frame(&mut stream, &hdr, msg);
            return;
        }
        let Some(rest) = uri.strip_prefix("ce://site/") else {
            let msg = b"expected ce://site/<slug>[/<path>]";
            let hdr = json!({"status": 400, "error": "invalid_ce_uri"});
            let _ = write_cebt_frame(&mut stream, &hdr, msg);
            return;
        };
        let base = rest.split('?').next().unwrap_or(rest);
        let (slug, rel) = match base.split_once('/') {
            Some((s, p)) => (s, p),
            None => (base, ""),
        };
        match resolve_site_file(&sites_root, slug, rel) {
            Ok((_, data, ct)) => {
                let hdr = json!({
                    "status": 200,
                    "ce_uri": format!("ce://site/{slug}"),
                    "content_type": ct,
                    "transport": "ce-scale-bluetooth",
                    "bt_mac": bt_info.bt_mac,
                    "bt_service_uuid": BT_SERVICE_UUID,
                    "bt_rfcomm_channel": BT_RFCOMM_CHANNEL,
                    "bytes": data.len(),
                });
                let _ = write_cebt_frame(&mut stream, &hdr, &data);
            }
            Err((code, msg)) => {
                let hdr = json!({"status": code, "error": msg});
                let _ = write_cebt_frame(&mut stream, &hdr, msg.as_bytes());
            }
        }
        return;
    }

    // Standard HTTP/1.1 fallback on the same ephemeral port (for local ce-net-browser)
    let mut buf = Vec::from(peek);
    let mut tmp = [0u8; 4096];
    if let Ok(n) = stream.read(&mut tmp) {
        buf.extend_from_slice(&tmp[..n]);
    }
    let req_str = String::from_utf8_lossy(&buf);
    let first_line = req_str.lines().next().unwrap_or("");
    let raw_target = first_line.split_whitespace().nth(1).unwrap_or("/");
    let path_only = raw_target.split('?').next().unwrap_or("/");

    let (status, ct, body): (u16, &str, Vec<u8>) = if path_only == "/health" || path_only == "/api/bt/status" {
        let j = json!({
            "ok": true,
            "ce_uri": "ce://bt/mesh",
            "transport": "ce-scale-bluetooth",
            "bt_service_uuid": BT_SERVICE_UUID,
            "bt_rfcomm_channel": BT_RFCOMM_CHANNEL,
            "bt_mac": bt_info.bt_mac,
            "sites": list_hosted_sites(&sites_root),
        });
        (200, "application/json; charset=utf-8", serde_json::to_vec_pretty(&j).unwrap_or_default())
    } else if path_only == "/api/bt/peers" {
        let peers_snapshot = peer_beacons.lock().map(|c| c.clone()).unwrap_or_default();
        let j = json!({
            "ok": true,
            "ce_uri": "ce://bt/mesh",
            "bt_service_uuid": BT_SERVICE_UUID,
            "ble_gatt_service_uuid": BLE_GATT_SERVICE_UUID,
            "bt_rfcomm_channel": BT_RFCOMM_CHANNEL,
            "bt_tether_channel": BT_TETHER_RFCOMM_CHANNEL,
            "bt_mac": bt_info.bt_mac,
            "peer_count": peers_snapshot.len(),
            "peers": peers_snapshot,
        });
        (200, "application/json; charset=utf-8", serde_json::to_vec_pretty(&j).unwrap_or_default())
    } else if let Some(after) = path_only.strip_prefix("/sites/") {
        let (slug, rel) = match after.split_once('/') {
            Some((s, p)) => (s, p),
            None => (after, ""),
        };
        match resolve_site_file(&sites_root, slug, rel) {
            Ok((_, data, ctype)) => (200, ctype, data),
            Err((code, msg)) => (code, "text/plain; charset=utf-8", msg.into_bytes()),
        }
    } else {
        (404, "text/plain; charset=utf-8", b"ce-bt-mesh: use /health or /sites/<slug>/".to_vec())
    };

    let status_text = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        _ => "Error",
    };
    let resp_hdr = format!(
        "HTTP/1.1 {status} {status_text}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nX-CE-Transport: ce-scale-bluetooth\r\nX-CE-BT-UUID: {BT_SERVICE_UUID}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(resp_hdr.as_bytes());
    let _ = stream.write_all(&body);
    let _ = stream.flush();
}

fn handle_client(
    stream: TcpStream,
    sites_root: Arc<PathBuf>,
    bt_info: Arc<BtAdapterInfo>,
    peer_beacons: Arc<Mutex<Vec<Value>>>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    handle_stream(stream, sites_root, bt_info, peer_beacons);
}

fn register_bt_mesh_entry(port: u16, bt_info: &BtAdapterInfo, sites: &[String]) {
    let dir = reg_dir();
    let _ = fs::create_dir_all(&dir);
    let endpoint = format!("http://127.0.0.1:{port}");
    let rec = json!({
        "schema": "ce-os/cell-registry@1",
        "cap": "net.bluetooth.mesh",
        "ce_uri": "ce://bt/mesh",
        "transport": "ce-scale-bluetooth",
        "protocol": "CEBT1",
        "bt_service_uuid": BT_SERVICE_UUID,
        "bt_rfcomm_channel": BT_RFCOMM_CHANNEL,
        "bt_mac": bt_info.bt_mac,
        "bnep_ip": bt_info.bnep_ip,
        "hardware_bt": bt_info.hardware_present,
        "endpoint": endpoint,
        "local_endpoint": endpoint,
        "bt_bridge_addr": format!("127.0.0.1:{port}"),
        "sites": sites,
        "status": "live",
        "pid": std::process::id(),
        "updated_unix": now_unix(),
    });
    let dst = dir.join("net.bluetooth.mesh.cell.json");
    let tmp = dir.join(format!("net.bluetooth.mesh.cell.json.{}.tmp", std::process::id()));
    if let Ok(s) = serde_json::to_string_pretty(&rec) {
        if fs::write(&tmp, s + "\n").is_ok() {
            let _ = fs::rename(&tmp, &dst);
        }
    }
}

fn register_bt_site_entry(slug: &str, title: &str, port: u16, bt_info: &BtAdapterInfo) {
    let dir = reg_dir();
    let _ = fs::create_dir_all(&dir);
    let local_ep = format!("http://127.0.0.1:{port}/sites/{slug}/");
    let rec = json!({
        "schema": "ce-os/cell-registry@1",
        "cap": format!("site.{slug}"),
        "ce_uri": format!("ce://site/{slug}"),
        "title": title,
        "transport": "ce-scale-bluetooth",
        "protocol": "CEBT1",
        "bt_service_uuid": BT_SERVICE_UUID,
        "bt_rfcomm_channel": BT_RFCOMM_CHANNEL,
        "bt_mac": bt_info.bt_mac,
        "bnep_ip": bt_info.bnep_ip,
        "endpoint": local_ep,
        "local_endpoint": local_ep,
        "bt_bridge_addr": format!("127.0.0.1:{port}"),
        "status": "live",
        "updated_unix": now_unix(),
    });
    let dst = dir.join(format!("site.{slug}.cell.json"));
    let tmp = dir.join(format!("site.{slug}.cell.json.{}.tmp", std::process::id()));
    if let Ok(s) = serde_json::to_string_pretty(&rec) {
        if fs::write(&tmp, s + "\n").is_ok() {
            let _ = fs::rename(&tmp, &dst);
        }
    }
}

fn existing_bt_mesh_port() -> Option<u16> {
    let raw = fs::read_to_string(reg_dir().join("net.bluetooth.mesh.cell.json")).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    let addr = v["bt_bridge_addr"].as_str()?;
    let port: u16 = addr.rsplit_once(':')?.1.parse().ok()?;
    // Verify it is actually listening right now
    let mut s = TcpStream::connect_timeout(&addr.parse().ok()?, Duration::from_millis(500)).ok()?;
    let _ = write_cebt_frame(&mut s, &json!({"op": "health"}), &[]);
    let (hdr, _) = read_cebt_frame(&mut s).ok()?;
    if hdr["status"].as_u64() == Some(200) {
        Some(port)
    } else {
        None
    }
}

pub fn cebt_fetch(bridge_addr: &str, ce_uri: &str) -> Result<(Value, Vec<u8>), String> {
    let mut s = TcpStream::connect(bridge_addr)
        .map_err(|e| format!("connect ce-bt-mesh bridge {bridge_addr}: {e}"))?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(10)));
    write_cebt_frame(&mut s, &json!({"op": "get", "ce_uri": ce_uri}), &[])?;
    read_cebt_frame(&mut s)
}

fn serve_loop(sites_root: PathBuf, bind_addr: &str) -> Result<(), String> {
    fs::create_dir_all(&sites_root).map_err(|e| e.to_string())?;
    let listener = TcpListener::bind(bind_addr).map_err(|e| format!("bind {bind_addr}: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    advertise_bluez_sdp_best_effort();
    let bt_info = Arc::new(probe_bluetooth_adapter());
    let sites = list_hosted_sites(&sites_root);
    register_bt_mesh_entry(port, &bt_info, &sites);

    // Refresh site registrations for all hosted BT sites on this port
    for uri in &sites {
        if let Some(slug) = uri.strip_prefix("ce://site/") {
            register_bt_site_entry(slug, slug, port, &bt_info);
        }
    }

    let root_arc = Arc::new(sites_root);
    let peer_beacons = Arc::new(Mutex::new(Vec::<Value>::new()));
    let active_conns = Arc::new(AtomicUsize::new(0));

    // Native Linux AF_BLUETOOTH RFCOMM ch 17 accept thread (replaces deprecated rfcomm+socat!)
    #[cfg(target_os = "linux")]
    {
        if let Ok(rf_listener) = rfcomm_native::RfcommListener::bind(BT_RFCOMM_CHANNEL) {
            let r_rf = Arc::clone(&root_arc);
            let bi_rf = Arc::clone(&bt_info);
            let pb_rf = Arc::clone(&peer_beacons);
            let ac_rf = Arc::clone(&active_conns);
            eprintln!("[ce-bt-mesh] native AF_BLUETOOTH RFCOMM listener active on channel {BT_RFCOMM_CHANNEL}");
            let _ = thread::Builder::new()
                .name("ce-bt-mesh-rfcomm".into())
                .spawn(move || {
                    loop {
                        let stream = match rf_listener.accept() {
                            Ok(s) => s,
                            Err(e)
                                if e.kind() == std::io::ErrorKind::Interrupted
                                    || e.kind() == std::io::ErrorKind::ConnectionAborted
                                    || e.kind() == std::io::ErrorKind::WouldBlock =>
                            {
                                continue;
                            }
                            Err(_) => {
                                // Transient accept error (e.g. EMFILE): backoff 1s and keep listening!
                                thread::sleep(Duration::from_secs(1));
                                continue;
                            }
                        };
                        if ac_rf.load(Ordering::Relaxed) >= MAX_CONCURRENT_CONNS {
                            continue;
                        }
                        stream.set_timeouts(Duration::from_secs(10));
                        ac_rf.fetch_add(1, Ordering::Relaxed);
                        let guard = ConnGuard(Arc::clone(&ac_rf));
                        let r = Arc::clone(&r_rf);
                        let bi = Arc::clone(&bi_rf);
                        let pb = Arc::clone(&pb_rf);
                        let _ = thread::spawn(move || {
                            let _g = guard;
                            handle_stream(stream, r, bi, pb);
                        });
                    }
                });
        }
    }

    eprintln!(
        "[ce-bt-mesh] serving ce://bt/mesh (CEBT1 + HTTP) on {bind_addr} (port {port}) | bt_mac={} | uuid={BT_SERVICE_UUID} | sites={}",
        bt_info.bt_mac,
        sites.len()
    );

    for incoming in listener.incoming() {
        let Ok(stream) = incoming else { continue };
        if active_conns.load(Ordering::Relaxed) >= MAX_CONCURRENT_CONNS {
            continue;
        }
        active_conns.fetch_add(1, Ordering::Relaxed);
        let guard = ConnGuard(Arc::clone(&active_conns));
        let r = Arc::clone(&root_arc);
        let bi = Arc::clone(&bt_info);
        let pb = Arc::clone(&peer_beacons);
        let _ = thread::spawn(move || {
            let _g = guard;
            handle_client(stream, r, bi, pb);
        });
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("status");

    match cmd {
        "-h" | "--help" | "help" => {
            println!(
                "ce-bt-mesh — ce-scale Bluetooth Mesh Transport & ce://site/<slug> Host (CEBT1)\n\
                 Usage:\n\
                   ce-bt-mesh status\n\
                   ce-bt-mesh host <dir> --name <slug> [--title <t>] [--json]\n\
                   ce-bt-mesh fetch <ce://site/slug> [--bridge host:port]\n\
                   ce-bt-mesh serve [--sites-dir <dir>] [--bind 127.0.0.1:0]"
            );
        }
        "status" => {
            let bt = probe_bluetooth_adapter();
            let sites = list_hosted_sites(&bt_sites_root());
            let live_port = existing_bt_mesh_port();
            let out = json!({
                "ok": true,
                "ce_uri": "ce://bt/mesh",
                "transport": "ce-scale-bluetooth",
                "protocol": "CEBT1",
                "bt_service_uuid": BT_SERVICE_UUID,
                "bt_rfcomm_channel": BT_RFCOMM_CHANNEL,
                "adapter": bt,
                "daemon_live": live_port.is_some(),
                "bridge_port": live_port,
                "hosted_sites": sites,
            });
            println!("{}", serde_json::to_string_pretty(&out).unwrap());
        }
        "serve" => {
            let mut sites_dir = bt_sites_root();
            let mut bind = "127.0.0.1:0".to_string();
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--sites-dir" if i + 1 < args.len() => {
                        sites_dir = PathBuf::from(&args[i + 1]);
                        i += 2;
                    }
                    "--bind" if i + 1 < args.len() => {
                        bind = args[i + 1].clone();
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            if let Err(e) = serve_loop(sites_dir, &bind) {
                eprintln!("[ce-bt-mesh] ERROR: {e}");
                std::process::exit(1);
            }
        }
        "host" => {
            let mut src_dir = PathBuf::from(".");
            let mut has_pos_dir = false;
            let mut slug = String::new();
            let mut title = String::new();
            let mut bind = "127.0.0.1:0".to_string();
            let mut json_out = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "-h" | "--help" => {
                        println!("Usage: ce-bt-mesh host <dir> --name <slug> [--title <t>] [--bind 127.0.0.1:0] [--json]");
                        return;
                    }
                    "--name" | "-n" if i + 1 < args.len() => {
                        slug = args[i + 1].clone();
                        i += 2;
                    }
                    "--title" | "-t" if i + 1 < args.len() => {
                        title = args[i + 1].clone();
                        i += 2;
                    }
                    "--bind" if i + 1 < args.len() => {
                        bind = args[i + 1].clone();
                        i += 2;
                    }
                    "--json" => {
                        json_out = true;
                        i += 1;
                    }
                    arg if !arg.starts_with('-') && !has_pos_dir => {
                        src_dir = PathBuf::from(arg);
                        has_pos_dir = true;
                        i += 1;
                    }
                    arg if !arg.starts_with('-') && slug.is_empty() => {
                        slug = arg.to_string();
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            let slug = match validate_slug(&slug) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("[ce-bt-mesh] ERROR: {e}");
                    std::process::exit(2);
                }
            };
            if title.is_empty() {
                title = slug.clone();
            }
            let root = bt_sites_root();
            let dst = root.join(&slug);
            let _ = fs::remove_dir_all(&dst);
            let (files, bytes) = match copy_dir_recursive(&src_dir, &dst) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("[ce-bt-mesh] ERROR: {e}");
                    std::process::exit(1);
                }
            };
            if !dst.join("index.html").is_file() {
                eprintln!("[ce-bt-mesh] ERROR: source directory must contain index.html");
                std::process::exit(1);
            }

            // Reuse running ce-bt-mesh daemon or spawn one in background
            let port = if let Some(p) = existing_bt_mesh_port() {
                p
            } else {
                let exe = env::current_exe().unwrap_or_else(|_| PathBuf::from("ce-bt-mesh"));
                let _ = Command::new(exe)
                    .args(["serve", "--sites-dir", &root.to_string_lossy(), "--bind", &bind])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
                let mut found = None;
                for _ in 0..40 {
                    thread::sleep(Duration::from_millis(100));
                    if let Some(p) = existing_bt_mesh_port() {
                        found = Some(p);
                        break;
                    }
                }
                match found {
                    Some(p) => p,
                    None => {
                        eprintln!("[ce-bt-mesh] ERROR: background ce-bt-mesh daemon failed to start");
                        std::process::exit(1);
                    }
                }
            };

            let bt_info = probe_bluetooth_adapter();
            register_bt_site_entry(&slug, &title, port, &bt_info);
            register_bt_mesh_entry(port, &bt_info, &list_hosted_sites(&root));

            // Self-verify over CEBT1 framed Bluetooth protocol!
            let (vhdr, vbody) = match cebt_fetch(&format!("127.0.0.1:{port}"), &format!("ce://site/{slug}")) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("[ce-bt-mesh] ERROR: CEBT1 self-verification failed: {e}");
                    std::process::exit(1);
                }
            };
            if vhdr["status"].as_u64() != Some(200) || vbody.is_empty() {
                eprintln!("[ce-bt-mesh] ERROR: CEBT1 verification returned non-200 or empty body");
                std::process::exit(1);
            }

            let receipt = json!({
                "ok": true,
                "slug": slug,
                "title": title,
                "ce_uri": format!("ce://site/{slug}"),
                "transport": "ce-scale-bluetooth",
                "protocol": "CEBT1",
                "bt_service_uuid": BT_SERVICE_UUID,
                "bt_rfcomm_channel": BT_RFCOMM_CHANNEL,
                "bt_mac": bt_info.bt_mac,
                "bridge_port": port,
                "files": files,
                "bytes": bytes,
                "verified_cebt1_bytes": vbody.len(),
                "mac_access_cmd": format!("ce-bt-open ce://site/{slug}"),
            });
            if json_out {
                println!("{}", serde_json::to_string_pretty(&receipt).unwrap());
            } else {
                println!(
                    "[ce-bt-mesh] Hosted ce://site/{slug} over ce-scale Bluetooth (CEBT1, uuid={BT_SERVICE_UUID}, ch={BT_RFCOMM_CHANNEL}, bt_mac={}, {} bytes verified)",
                    bt_info.bt_mac,
                    vbody.len()
                );
                println!("  Canonical URI : ce://site/{slug}");
                println!("  Mac Access    : ce-bt-open ce://site/{slug}");
            }
        }
        "fetch" => {
            if args.len() < 2 {
                eprintln!("Usage: ce-bt-mesh fetch <ce://site/slug> [--bridge host:port]");
                std::process::exit(2);
            }
            let uri = &args[1];
            let mut bridge = String::new();
            let mut i = 2;
            while i < args.len() {
                if args[i] == "--bridge" && i + 1 < args.len() {
                    bridge = args[i + 1].clone();
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if bridge.is_empty() {
                if let Some(p) = existing_bt_mesh_port() {
                    bridge = format!("127.0.0.1:{p}");
                } else {
                    eprintln!("[ce-bt-mesh] ERROR: no live ce-bt-mesh bridge found (pass --bridge host:port)");
                    std::process::exit(1);
                }
            }
            match cebt_fetch(&bridge, uri) {
                Ok((hdr, body)) => {
                    if hdr["status"].as_u64() != Some(200) {
                        eprintln!("[ce-bt-mesh] ERROR: {hdr}");
                        std::process::exit(1);
                    }
                    let _ = std::io::stdout().write_all(&body);
                }
                Err(e) => {
                    eprintln!("[ce-bt-mesh] ERROR: {e}");
                    std::process::exit(1);
                }
            }
        }
        "beacon" => {
            // Submit a local/peer beacon JSON into local ce-bt-mesh (if running) AND persist /run/ce-os/bt-self-beacon.json
            // NOTE: `args` already skipped argv[0] (`args[0] == "beacon"`), so flags start at index 1!
            let mut payload_raw = String::new();
            let mut bridge_addr = String::new();
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--payload" if i + 1 < args.len() => {
                        payload_raw = args[i + 1].clone();
                        i += 2;
                    }
                    "--bridge" if i + 1 < args.len() => {
                        bridge_addr = args[i + 1].clone();
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            if payload_raw.is_empty() {
                eprintln!("[ce-bt-mesh] ERROR: beacon requires --payload <json>");
                std::process::exit(2);
            }
            let parsed: Value = match serde_json::from_str::<Value>(&payload_raw) {
                Ok(v) if v.is_object() => v,
                _ => {
                    eprintln!("[ce-bt-mesh] ERROR: --payload must be a JSON object");
                    std::process::exit(2);
                }
            };
            let self_beacon_path = PathBuf::from(
                env::var("CE_BT_SELF_BEACON_PATH").unwrap_or_else(|_| "/run/ce-os/bt-self-beacon.json".into()),
            );
            if let Some(parent) = self_beacon_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let self_tmp = self_beacon_path.with_extension(format!("json.{}.{}.tmp", std::process::id(), seq));
            if fs::write(&self_tmp, format!("{}\n", parsed).as_bytes()).is_ok() {
                let _ = fs::rename(&self_tmp, &self_beacon_path);
            }

            // Discover local running ce-bt-mesh bridge if --bridge omitted
            if bridge_addr.is_empty() {
                let reg = reg_dir().join("net.bluetooth.mesh.cell.json");
                if let Ok(raw) = fs::read_to_string(&reg) {
                    if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                        if let Some(ep) = v["local_endpoint"].as_str().or_else(|| v["endpoint"].as_str()) {
                            bridge_addr = ep
                                .trim_start_matches("http://")
                                .trim_start_matches("https://")
                                .trim_end_matches('/')
                                .to_string();
                        }
                    }
                }
            }
            let mut sent = false;
            let mut bridge_status: u64 = 0;
            if !bridge_addr.is_empty() {
                let node_name = parsed["node_name"]
                    .as_str()
                    .or_else(|| parsed["device_id"].as_str())
                    .or_else(|| parsed["hostname"].as_str())
                    .unwrap_or("ce-os-node")
                    .to_string();
                let mut enriched = parsed.clone();
                if let Some(obj) = enriched.as_object_mut() {
                    obj.entry("node_name").or_insert_with(|| json!(node_name));
                    obj.entry("bt_tether_channel").or_insert_with(|| json!(BT_TETHER_RFCOMM_CHANNEL));
                }
                if let Ok(mut stream) = TcpStream::connect(&bridge_addr) {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
                    let body = serde_json::to_vec(&enriched).unwrap_or_default();
                    let hdr = json!({"op": "beacon", "node_name": node_name});
                    if write_cebt_frame(&mut stream, &hdr, &body).is_ok() {
                        if let Ok((resp_hdr, _)) = read_cebt_frame(&mut stream) {
                            bridge_status = resp_hdr["status"].as_u64().unwrap_or(0);
                            sent = bridge_status == 200;
                        }
                    }
                }
            }
            println!(
                "{}",
                json!({
                    "ok": true,
                    "bt_tether_channel": BT_TETHER_RFCOMM_CHANNEL,
                    "self_beacon": self_beacon_path.display().to_string(),
                    "forwarded_to_bridge": sent,
                    "bridge_status": bridge_status,
                })
            );
        }
        _ => {
            eprintln!("Usage: ce-bt-mesh [status | host <dir> --name <slug> | serve | fetch <ce://site/slug> | beacon --payload <json>]");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cebt1_bluetooth_site_host_and_fetch_roundtrip() {
        let base = PathBuf::from("/dev/shm/ce-bt-mesh-unit-test");
        let _ = fs::remove_dir_all(&base);
        let site_src = base.join("site");
        let sites_root = base.join("hosted");
        fs::create_dir_all(&site_src).unwrap();
        fs::write(
            site_src.join("index.html"),
            "<!doctype html><html><title>BT Solar</title><body>Hello Mac over ce-scale Bluetooth!</body></html>",
        )
        .unwrap();
        copy_dir_recursive(&site_src, &sites_root.join("bt-solar")).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let root_arc = Arc::new(sites_root);
        let bt_info = Arc::new(probe_bluetooth_adapter());
        let peer_beacons = Arc::new(Mutex::new(Vec::<Value>::new()));
        thread::spawn(move || {
            for incoming in listener.incoming().take(6) {
                if let Ok(s) = incoming {
                    handle_client(s, Arc::clone(&root_arc), Arc::clone(&bt_info), Arc::clone(&peer_beacons));
                }
            }
        });

        let (hdr, body) = cebt_fetch(&format!("127.0.0.1:{port}"), "ce://site/bt-solar").unwrap();
        assert_eq!(hdr["status"], 200);
        assert_eq!(hdr["ce_uri"], "ce://site/bt-solar");
        assert_eq!(hdr["transport"], "ce-scale-bluetooth");
        assert!(String::from_utf8_lossy(&body).contains("Hello Mac over ce-scale Bluetooth!"));

        // Raw-IP ce://web/ MUST be refused on CEBT1!
        let (bad_hdr, _) = cebt_fetch(&format!("127.0.0.1:{port}"), "ce://web/192.168.1.5:8080/").unwrap();
        assert_eq!(bad_hdr["status"], 400);
        assert_eq!(bad_hdr["error"], "raw_ip_refused");

        // Verify ce-scale 7-transport beacon exchange & key-scoped cache protection over CEBT1!
        let mut bs = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
        let pk_a = "11".repeat(32);
        let sig_a = "22".repeat(64);
        let beacon_body = serde_json::to_vec(&json!({
            "version": 1,
            "node_name": "macbook-gw",
            "ed25519_pk_hex": pk_a,
            "sig_hex": sig_a,
            "bt_mac": "AA:BB:CC:DD:EE:11",
            "bt_tether_channel": 7,
            "internet_gateway": true,
        }))
        .unwrap();
        write_cebt_frame(&mut bs, &json!({"op": "beacon", "node_name": "macbook-gw"}), &beacon_body).unwrap();
        let (bhdr, bbody) = read_cebt_frame(&mut bs).unwrap();
        assert_eq!(bhdr["status"], 200);
        let bjson: Value = serde_json::from_slice(&bbody).unwrap();
        assert_eq!(bjson["bt_tether_channel"], 7);
        assert_eq!(bjson["peers"].as_array().unwrap().len(), 1);
        assert_eq!(bjson["peers"][0]["node_name"], "macbook-gw");

        // Unsigned beacon MUST be rejected with 400!
        let mut bad_bs = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
        let unsigned_body = serde_json::to_vec(&json!({"node_name": "macbook-gw"})).unwrap();
        write_cebt_frame(&mut bad_bs, &json!({"op": "beacon"}), &unsigned_body).unwrap();
        let (uhdr, _) = read_cebt_frame(&mut bad_bs).unwrap();
        assert_eq!(uhdr["status"], 400);

        let mut ps = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
        write_cebt_frame(&mut ps, &json!({"op": "peers"}), &[]).unwrap();
        let (phdr, pbody) = read_cebt_frame(&mut ps).unwrap();
        assert_eq!(phdr["status"], 200);
        let pjson: Value = serde_json::from_slice(&pbody).unwrap();
        assert_eq!(pjson["peer_count"], 1);

        let _ = fs::remove_dir_all(&base);
    }
}
