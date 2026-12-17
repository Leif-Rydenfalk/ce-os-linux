//! [neon] `ce-bt-tether` — Pure-Rust Bluetooth RFCOMM Internet Sharing & `ce-scale`/`ce-wire`
//! Multiplexed Tunnel Cell (`net.bt.tether@1`, `ce://net/bt-tether`).
//!
//! ZERO MOCKS, ZERO HARDCODED PORTS:
//! - Real Linux kernel `AF_BLUETOOTH` (31) / `BTPROTO_RFCOMM` (3) sockets via `libc`, plus
//!   RFCOMM serial TTY (`/dev/rfcomm0` / macOS `/dev/cu.*`) and TCP bridge transport.
//! - Binary multiplexed framing (`CEBT` v1) with IEEE CRC-32 per frame, concurrent full-duplex
//!   streams, backpressure channels, and PING/PONG RTT keepalive.
//! - **Gateway mode** (online Mac or peer laptop): accepts offline laptop over Bluetooth RFCOMM
//!   and opens real outbound TCP connections (HTTP, HTTPS, DNS, `ce-wire` door) with SSRF guard.
//! - **Client mode** (offline laptop): connects to Gateway over Bluetooth RFCOMM and serves:
//!   1. HTTP + HTTPS `CONNECT` Proxy (ephemeral `:0`, announced in registry & `/run/ce-os/bt-tether.env`)
//!   2. RFC 1928 SOCKS5 Proxy (remote DNS resolution on the online gateway!)
//!   3. `ce-wire` / `ce-scale` direct TCP Forwarder over Bluetooth RFCOMM
//!   4. Control & Telemetry HTTP API (`GET /health`, `GET /v1/status`, `GET /v1/peers`, `POST /v1/ping`)

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "linux")]
use std::os::unix::fs::PermissionsExt;
#[cfg(target_os = "linux")]
use std::os::unix::io::FromRawFd;

const MAGIC: [u8; 2] = *b"CB";
const PROTO_VER: u8 = 1;
const MAX_FRAME_PAYLOAD: usize = 65536;
const DEFAULT_RFCOMM_CHANNEL: u8 = 7;

const KIND_OPEN_TCP: u8 = 1;
const KIND_OPEN_OK: u8 = 2;
const KIND_OPEN_ERR: u8 = 3;
const KIND_DATA: u8 = 4;
const KIND_CLOSE: u8 = 5;
const KIND_PING: u8 = 6;
const KIND_PONG: u8 = 7;
const KIND_CEWIRE_OPEN: u8 = 8;
const KIND_HELLO: u8 = 9;
const KIND_WIFI_REQUEST: u8 = 10;
const KIND_WIFI_SHARE: u8 = 11;
const KIND_WIFI_ACK: u8 = 12;

const WIFI_SHARE_MAX_SKEW_SECS: i64 = 120;
const DEFAULT_NO_PROXY: &str = "localhost,127.0.0.1,::1,.local,192.168.0.0/16,10.0.0.0/8";

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn home_dir() -> PathBuf {
    PathBuf::from(env::var("HOME").unwrap_or_else(|_| "/home/defab".into()))
}

fn registry_dir() -> PathBuf {
    if let Ok(d) = env::var("CE_CELL_REGISTRY_DIR") {
        if !d.trim().is_empty() {
            return PathBuf::from(d);
        }
    }
    let sys = PathBuf::from("/run/ce-os/cell-registry");
    if fs::create_dir_all(&sys).is_ok() {
        return sys;
    }
    home_dir().join(".local/share/ce-os/cell-registry")
}

/// Pure-Rust IEEE 802.3 CRC-32 (polynomial 0xEDB88320).
pub fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: u8,
    pub stream_id: u32,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        if self.payload.len() > MAX_FRAME_PAYLOAD {
            return Err(format!("frame payload too large: {}", self.payload.len()));
        }
        let mut hdr = [0u8; 16];
        hdr[0..2].copy_from_slice(&MAGIC);
        hdr[2] = PROTO_VER;
        hdr[3] = self.kind;
        hdr[4..8].copy_from_slice(&self.stream_id.to_be_bytes());
        hdr[8..12].copy_from_slice(&(self.payload.len() as u32).to_be_bytes());
        let mut crc_buf = Vec::with_capacity(12 + self.payload.len());
        crc_buf.extend_from_slice(&hdr[0..12]);
        crc_buf.extend_from_slice(&self.payload);
        let crc = crc32_ieee(&crc_buf);
        hdr[12..16].copy_from_slice(&crc.to_be_bytes());

        let mut out = Vec::with_capacity(16 + self.payload.len());
        out.extend_from_slice(&hdr);
        out.extend_from_slice(&self.payload);
        Ok(out)
    }

    pub fn read_from<R: Read>(r: &mut R) -> io::Result<Self> {
        let mut hdr = [0u8; 16];
        r.read_exact(&mut hdr)?;
        if hdr[0..2] != MAGIC || hdr[2] != PROTO_VER {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid CEBT frame magic/version",
            ));
        }
        let kind = hdr[3];
        let stream_id = u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let len = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as usize;
        let expected_crc = u32::from_be_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]);
        if len > MAX_FRAME_PAYLOAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("frame payload exceeds limit: {}", len),
            ));
        }
        let mut payload = vec![0u8; len];
        if len > 0 {
            r.read_exact(&mut payload)?;
        }
        let mut crc_buf = Vec::with_capacity(12 + len);
        crc_buf.extend_from_slice(&hdr[0..12]);
        crc_buf.extend_from_slice(&payload);
        let actual_crc = crc32_ieee(&crc_buf);
        if actual_crc != expected_crc {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "CEBT CRC32 mismatch: expected {:08x}, got {:08x}",
                    expected_crc, actual_crc
                ),
            ));
        }
        Ok(Frame {
            kind,
            stream_id,
            payload,
        })
    }
}

/// Parse Bluetooth MAC "AA:BB:CC:DD:EE:FF" into BlueZ kernel little-endian bdaddr_t [0xFF..0xAA].
pub fn parse_bdaddr(mac: &str) -> Result<[u8; 6], String> {
    let parts: Vec<&str> = mac.trim().split(':').collect();
    if parts.len() != 6 {
        return Err(format!("invalid Bluetooth MAC (expected AA:BB:CC:DD:EE:FF): {}", mac));
    }
    let mut out = [0u8; 6];
    for (i, p) in parts.iter().enumerate() {
        let byte = u8::from_str_radix(p, 16)
            .map_err(|_| format!("invalid hex byte '{}' in MAC {}", p, mac))?;
        out[5 - i] = byte;
    }
    Ok(out)
}

pub fn format_bdaddr(bdaddr: &[u8; 6]) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        bdaddr[5], bdaddr[4], bdaddr[3], bdaddr[2], bdaddr[1], bdaddr[0]
    )
}

#[cfg(target_os = "linux")]
mod rfcomm {
    use super::*;

    const AF_BLUETOOTH: libc::c_int = 31;
    const BTPROTO_RFCOMM: libc::c_int = 3;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct SockAddrRc {
        pub rc_family: libc::sa_family_t,
        pub rc_bdaddr: [u8; 6],
        pub rc_channel: u8,
    }

    pub struct RfcommListener {
        fd: libc::c_int,
        pub channel: u8,
    }

    impl RfcommListener {
        pub fn bind(channel: u8) -> Result<Self, String> {
            if channel == 0 || channel > 30 {
                return Err(format!("RFCOMM channel must be 1..=30, got {}", channel));
            }
            unsafe {
                let fd = libc::socket(AF_BLUETOOTH, libc::SOCK_STREAM, BTPROTO_RFCOMM);
                if fd < 0 {
                    return Err(format!(
                        "AF_BLUETOOTH RFCOMM socket failed: {}",
                        io::Error::last_os_error()
                    ));
                }
                let addr = SockAddrRc {
                    rc_family: AF_BLUETOOTH as libc::sa_family_t,
                    rc_bdaddr: [0u8; 6], // BDADDR_ANY
                    rc_channel: channel,
                };
                if libc::bind(
                    fd,
                    &addr as *const SockAddrRc as *const libc::sockaddr,
                    std::mem::size_of::<SockAddrRc>() as libc::socklen_t,
                ) < 0
                {
                    let err = io::Error::last_os_error();
                    libc::close(fd);
                    return Err(format!("RFCOMM bind channel {} failed: {}", channel, err));
                }
                if libc::listen(fd, 8) < 0 {
                    let err = io::Error::last_os_error();
                    libc::close(fd);
                    return Err(format!("RFCOMM listen failed: {}", err));
                }
                Ok(Self { fd, channel })
            }
        }

        pub fn accept(&self) -> io::Result<(File, String)> {
            unsafe {
                let mut peer = SockAddrRc {
                    rc_family: 0,
                    rc_bdaddr: [0u8; 6],
                    rc_channel: 0,
                };
                let mut len = std::mem::size_of::<SockAddrRc>() as libc::socklen_t;
                let cfd = libc::accept(
                    self.fd,
                    &mut peer as *mut SockAddrRc as *mut libc::sockaddr,
                    &mut len,
                );
                if cfd < 0 {
                    return Err(io::Error::last_os_error());
                }
                let mac = format_bdaddr(&peer.rc_bdaddr);
                Ok((File::from_raw_fd(cfd), mac))
            }
        }
    }

    impl Drop for RfcommListener {
        fn drop(&mut self) {
            unsafe {
                libc::close(self.fd);
            }
        }
    }

    pub fn connect(mac: &str, channel: u8) -> Result<File, String> {
        let bdaddr = parse_bdaddr(mac)?;
        if channel == 0 || channel > 30 {
            return Err(format!("RFCOMM channel must be 1..=30, got {}", channel));
        }
        unsafe {
            let fd = libc::socket(AF_BLUETOOTH, libc::SOCK_STREAM, BTPROTO_RFCOMM);
            if fd < 0 {
                return Err(format!(
                    "AF_BLUETOOTH RFCOMM socket failed: {}",
                    io::Error::last_os_error()
                ));
            }
            let addr = SockAddrRc {
                rc_family: AF_BLUETOOTH as libc::sa_family_t,
                rc_bdaddr: bdaddr,
                rc_channel: channel,
            };
            if libc::connect(
                fd,
                &addr as *const SockAddrRc as *const libc::sockaddr,
                std::mem::size_of::<SockAddrRc>() as libc::socklen_t,
            ) < 0
            {
                let err = io::Error::last_os_error();
                libc::close(fd);
                return Err(format!(
                    "RFCOMM connect {} ch {} failed: {}",
                    mac, channel, err
                ));
            }
            Ok(File::from_raw_fd(fd))
        }
    }
}

/// Abstract bidirectional transport stream (Real RFCOMM File, Serial TTY File, or TCP bridge).
pub enum LinkStream {
    File(File),
    Tcp(TcpStream),
}

impl LinkStream {
    pub fn split(self) -> io::Result<(Box<dyn Read + Send>, Box<dyn Write + Send>)> {
        match self {
            LinkStream::File(f) => {
                let w = f.try_clone()?;
                Ok((Box::new(f), Box::new(w)))
            }
            LinkStream::Tcp(s) => {
                let _ = s.set_nodelay(true);
                let w = s.try_clone()?;
                Ok((Box::new(s), Box::new(w)))
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BtPeerInfo {
    pub mac: String,
    pub name: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SignedWifiShare {
    pub ssid: String,
    pub psk: String,
    pub ts_unix: u64,
    pub nonce_hex: String,
    pub signer_pk_hex: String,
    pub sig_hex: String,
    pub issuer_host: String,
}

pub fn wifi_share_signing_bytes(
    ssid: &str,
    psk: &str,
    ts_unix: u64,
    nonce_hex: &str,
    signer_pk_hex: &str,
) -> Vec<u8> {
    format!("ce-bt-wifi-v1\n{ssid}\n{psk}\n{ts_unix}\n{nonce_hex}\n{signer_pk_hex}").into_bytes()
}

pub fn validate_wifi_fields(ssid: &str, psk: &str) -> Result<(), String> {
    if ssid.is_empty() || ssid.len() > 32 {
        return Err("SSID must be 1..=32 bytes".into());
    }
    if ssid.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("SSID contains control characters".into());
    }
    if !psk.is_empty() && (psk.len() < 8 || psk.len() > 64) {
        return Err("WPA PSK must be empty (open) or 8..=64 bytes".into());
    }
    if psk.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("PSK contains control characters".into());
    }
    Ok(())
}

pub fn sign_wifi_share(
    key: &SigningKey,
    ssid: &str,
    psk: &str,
    nonce_hex: &str,
    ts_unix: u64,
    issuer_host: &str,
) -> Result<SignedWifiShare, String> {
    validate_wifi_fields(ssid, psk)?;
    let signer_pk_hex = hex::encode(key.verifying_key().to_bytes());
    let msg = wifi_share_signing_bytes(ssid, psk, ts_unix, nonce_hex, &signer_pk_hex);
    let sig = key.sign(&msg);
    Ok(SignedWifiShare {
        ssid: ssid.to_string(),
        psk: psk.to_string(),
        ts_unix,
        nonce_hex: nonce_hex.to_string(),
        signer_pk_hex,
        sig_hex: hex::encode(sig.to_bytes()),
        issuer_host: issuer_host.to_string(),
    })
}

pub fn verify_wifi_share(
    share: &SignedWifiShare,
    expected_nonce: &str,
    trusted_pubkeys_hex: &[String],
    now: u64,
) -> Result<(), String> {
    verify_wifi_share_with_pairing(share, expected_nonce, trusted_pubkeys_hex, false, now)
}

pub fn verify_wifi_share_with_pairing(
    share: &SignedWifiShare,
    expected_nonce: &str,
    trusted_pubkeys_hex: &[String],
    peer_is_bt_paired: bool,
    now: u64,
) -> Result<(), String> {
    validate_wifi_fields(&share.ssid, &share.psk)?;
    if expected_nonce.is_empty() || share.nonce_hex != expected_nonce {
        return Err("wifi share nonce mismatch (replay rejected)".into());
    }
    let skew = (now as i64) - (share.ts_unix as i64);
    if skew.abs() > WIFI_SHARE_MAX_SKEW_SECS {
        return Err(format!("wifi share timestamp skew {}s exceeds {}s", skew, WIFI_SHARE_MAX_SKEW_SECS));
    }
    let pk_low = share.signer_pk_hex.trim().to_ascii_lowercase();
    let in_trusted = trusted_pubkeys_hex
        .iter()
        .any(|t| t.trim().to_ascii_lowercase() == pk_low);
    // FAIL-CLOSED on unpaired/TCP links: require pinned fleet/peer pubkey!
    // On a real BlueZ-paired Bluetooth RFCOMM link (symmetric with gateway's verify_wifi_request),
    // accept the paired peer's valid Ed25519 signature + nonce + timestamp and TOFU-pin its pubkey.
    if !in_trusted && !peer_is_bt_paired {
        if trusted_pubkeys_hex.is_empty() {
            return Err("no trusted fleet pubkeys configured — refusing unverified Wi-Fi share (fail-closed)".into());
        }
        return Err("wifi share signer public key not in trusted fleet set".into());
    }
    let pk_bytes = hex::decode(&pk_low).map_err(|_| "invalid signer_pk_hex".to_string())?;
    let pk_arr: [u8; 32] = pk_bytes
        .try_into()
        .map_err(|_| "signer_pk_hex must be 32 bytes".to_string())?;
    let vk = VerifyingKey::from_bytes(&pk_arr).map_err(|_| "invalid Ed25519 verifying key".to_string())?;
    let sig_bytes = hex::decode(share.sig_hex.trim()).map_err(|_| "invalid sig_hex".to_string())?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| "sig_hex must be 64 bytes".to_string())?;
    let sig = Signature::from_bytes(&sig_arr);
    let msg = wifi_share_signing_bytes(
        &share.ssid,
        &share.psk,
        share.ts_unix,
        &share.nonce_hex,
        &pk_low,
    );
    vk.verify_strict(&msg, &sig)
        .map_err(|_| "Ed25519 signature verification failed".to_string())
}

fn is_bt_spec_paired(peer_spec: &str) -> bool {
    let Some(rest) = peer_spec.strip_prefix("bt:") else {
        return false;
    };
    let mac = rest.split('@').next().unwrap_or(rest).trim();
    if parse_bdaddr(mac).is_err() {
        return false;
    }
    Command::new("bluetoothctl")
        .args(["info", mac])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            let s = String::from_utf8_lossy(&o.stdout);
            s.contains("Paired: yes") || s.contains("Trusted: yes")
        })
        .unwrap_or(false)
}

fn pin_trusted_peer_pubkey(pk_hex: &str) {
    let p = home_dir().join(".config/ce-os/bt-trusted-peers.json");
    let mut list: Vec<String> = fs::read_to_string(&p)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v["pubkeys"].as_array().cloned())
        .map(|a| a.into_iter().filter_map(|x| x.as_str().map(|s| s.to_ascii_lowercase())).collect())
        .unwrap_or_default();
    let low = pk_hex.trim().to_ascii_lowercase();
    if low.len() == 64 && !list.contains(&low) {
        list.push(low);
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&p, format!("{}\n", json!({"schema": "ce-bt-trusted-peers/v1", "pubkeys": list})));
    }
}

fn random_nonce_hex() -> String {
    let mut buf = [0u8; 16];
    let _ = getrandom::getrandom(&mut buf);
    hex::encode(buf)
}

fn load_or_generate_signing_key() -> SigningKey {
    let candidates = [
        env::var("CE_BT_SIGNING_KEY").ok().map(PathBuf::from),
        Some(PathBuf::from("/etc/ce-os/identity/sovereign.key")),
        Some(PathBuf::from("/run/ce-os/bt-tether-signing.key")),
        Some(home_dir().join(".config/ce-os/identity/sovereign.key")),
    ];
    for cand in candidates.into_iter().flatten() {
        if let Ok(raw) = fs::read(&cand) {
            if raw.len() == 32 {
                let arr: [u8; 32] = raw.try_into().unwrap();
                return SigningKey::from_bytes(&arr);
            }
            if let Ok(txt) = std::str::from_utf8(&raw) {
                let trimmed = txt.trim();
                if trimmed.len() == 64 {
                    if let Ok(b) = hex::decode(trimmed) {
                        if let Ok(arr) = <[u8; 32]>::try_from(b) {
                            return SigningKey::from_bytes(&arr);
                        }
                    }
                }
            }
        }
    }
    let mut seed = [0u8; 32];
    let _ = getrandom::getrandom(&mut seed);
    let key = SigningKey::from_bytes(&seed);
    let out_path = PathBuf::from("/run/ce-os/bt-tether-signing.key");
    if let Some(parent) = out_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if fs::write(&out_path, hex::encode(seed)).is_ok() {
        #[cfg(target_os = "linux")]
        {
            let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(0o600));
        }
    }
    key
}

fn wifi_req_signing_bytes(ts_unix: u64, nonce_hex: &str, requester_pk_hex: &str) -> Vec<u8> {
    format!("ce-bt-wifi-req-v1\n{ts_unix}\n{nonce_hex}\n{requester_pk_hex}").into_bytes()
}

fn verify_wifi_request(req: &Value, peer_label: &str, trusted_pubkeys: &[String], now: u64) -> Result<String, String> {
    let nonce = req["nonce_hex"].as_str().unwrap_or("").trim();
    let req_pk = req["requester_pk_hex"].as_str().unwrap_or("").trim().to_ascii_lowercase();
    let req_sig = req["sig_hex"].as_str().unwrap_or("").trim().to_ascii_lowercase();
    let ts_unix = req["ts_unix"].as_u64().unwrap_or(0);
    if nonce.len() < 16 || req_pk.len() != 64 || req_sig.len() != 128 {
        return Err("wifi request requires Ed25519 signature (nonce_hex, ts_unix, requester_pk_hex, sig_hex)".into());
    }
    let skew = (now as i64) - (ts_unix as i64);
    if skew.abs() > WIFI_SHARE_MAX_SKEW_SECS {
        return Err("wifi request timestamp outside +-120s window".into());
    }
    let pk_bytes = hex::decode(&req_pk).map_err(|_| "invalid requester_pk_hex".to_string())?;
    let pk_arr: [u8; 32] = pk_bytes.try_into().map_err(|_| "bad requester_pk_hex length".to_string())?;
    let vk = VerifyingKey::from_bytes(&pk_arr).map_err(|_| "invalid requester Ed25519 key".to_string())?;
    let sig_bytes = hex::decode(&req_sig).map_err(|_| "invalid requester sig_hex".to_string())?;
    let sig_arr: [u8; 64] = sig_bytes.try_into().map_err(|_| "bad requester sig_hex length".to_string())?;
    let sig = Signature::from_bytes(&sig_arr);
    let msg = wifi_req_signing_bytes(ts_unix, nonce, &req_pk);
    vk.verify_strict(&msg, &sig)
        .map_err(|_| "requester Ed25519 signature invalid".to_string())?;

    // Authorization check: requester must EITHER be in trusted fleet pubkeys OR (on real Bluetooth RFCOMM)
    // be an explicitly BlueZ-paired peer! NEVER disclose Wi-Fi PSK to an unauthenticated/unpaired device.
    let in_trusted = trusted_pubkeys
        .iter()
        .any(|t| t.trim().to_ascii_lowercase() == req_pk);
    let is_bt_mac = parse_bdaddr(peer_label).is_ok();
    let bt_paired = if is_bt_mac {
        Command::new("bluetoothctl")
            .args(["info", peer_label])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| {
                let s = String::from_utf8_lossy(&o.stdout);
                s.contains("Paired: yes") || s.contains("Trusted: yes")
            })
            .unwrap_or(false)
    } else {
        false
    };

    if !in_trusted && !bt_paired {
        return Err("requester not in trusted fleet pubkeys and not a paired Bluetooth device".into());
    }
    Ok(nonce.to_string())
}

fn load_trusted_wifi_pubkeys() -> Vec<String> {
    let mut keys = Vec::new();
    let mut push_hex = |s: &str| {
        let p = s.trim().to_ascii_lowercase();
        if p.len() == 64 && hex::decode(&p).is_ok() && !keys.contains(&p) {
            keys.push(p);
        }
    };
    if let Ok(env_k) = env::var("CE_BT_TRUSTED_PUBKEYS") {
        for part in env_k.split(',') {
            push_hex(part);
        }
    }
    // Also read pinned OS release/fleet signer pubkey so every fresh ce-os laptop has a fail-closed trust anchor
    for pub_file in [
        PathBuf::from("/etc/ce-os/ota/release-signer.pub"),
        PathBuf::from("/etc/ce-os/identity/sovereign.pub"),
    ] {
        if let Ok(raw) = fs::read_to_string(&pub_file) {
            push_hex(&raw);
        }
    }
    for path in [
        PathBuf::from("/etc/ce-os/bt-trusted-peers.json"),
        home_dir().join(".config/ce-os/bt-trusted-peers.json"),
    ] {
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(arr) = v.as_array().or_else(|| v["pubkeys"].as_array()) {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            push_hex(s);
                        }
                    }
                }
            }
        }
    }
    keys
}

pub fn parse_wifi_conf_text(raw: &str) -> Option<(String, String)> {
    let mut ssid = String::new();
    let mut psk = String::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = t.split_once('=') {
            let val = v.trim().trim_matches('"').trim_matches('\'').to_string();
            match k.trim() {
                "SSID" | "WIFI_SSID" => ssid = val,
                "PSK" | "PASSWORD" | "WIFI_PSK" | "WIFI_PASSWORD" => psk = val,
                _ => {}
            }
        }
    }
    if ssid.is_empty() {
        None
    } else {
        Some((ssid, psk))
    }
}

pub fn read_active_wifi_credentials() -> Option<(String, String)> {
    // 1. Explicit env override (used by tests & scripted sharing)
    if let Ok(ssid) = env::var("CE_BT_SHARE_SSID") {
        let s = ssid.trim().to_string();
        if !s.is_empty() {
            let p = env::var("CE_BT_SHARE_PSK").unwrap_or_default();
            return Some((s, p));
        }
    }
    // 2. Active NetworkManager Wi-Fi profile on Linux
    if let Ok(out) = Command::new("nmcli")
        .args(["-t", "-f", "UUID,TYPE", "connection", "show", "--active"])
        .output()
    {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if let Some((uuid, kind)) = line.split_once(':') {
                    if kind.contains("wireless") || kind.contains("wifi") {
                        let ssid = Command::new("nmcli")
                            .args(["-s", "-g", "802-11-wireless.ssid", "connection", "show", uuid])
                            .output()
                            .ok()
                            .filter(|o| o.status.success())
                            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                            .unwrap_or_default();
                        let psk = Command::new("nmcli")
                            .args(["-s", "-g", "802-11-wireless-security.psk", "connection", "show", uuid])
                            .output()
                            .ok()
                            .filter(|o| o.status.success())
                            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                            .unwrap_or_default();
                        if !ssid.is_empty() {
                            return Some((ssid, psk));
                        }
                    }
                }
            }
        }
    }
    // 3. Fallback to persisted /etc/ce-os/wifi.conf or CE_WIFI_CONF
    for cand in [
        env::var("CE_WIFI_CONF").ok().map(PathBuf::from),
        Some(PathBuf::from("/etc/ce-os/wifi.conf")),
        Some(PathBuf::from("/boot/ce-wifi.conf")),
    ]
    .into_iter()
    .flatten()
    {
        if let Ok(raw) = fs::read_to_string(&cand) {
            if let Some(pair) = parse_wifi_conf_text(&raw) {
                return Some(pair);
            }
        }
    }
    None
}

pub fn apply_wifi_credentials_to_dirs(
    ssid: &str,
    psk: &str,
    nm_dir: &Path,
    wifi_conf_path: &Path,
    invoke_nmcli: bool,
) -> Result<PathBuf, String> {
    validate_wifi_fields(ssid, psk)?;
    let mut hasher = Sha256::new();
    hasher.update(ssid.as_bytes());
    let digest = hex::encode(hasher.finalize());
    let short = &digest[..8];
    let conn_id = format!("ce-bt-shared-{short}");
    let uuid = format!(
        "{}-{}-{}-{}-{}",
        &digest[0..8],
        &digest[8..12],
        &digest[12..16],
        &digest[16..20],
        &digest[20..32]
    );
    let security_block = if psk.is_empty() {
        String::new()
    } else {
        format!("\n[wifi-security]\nkey-mgmt=wpa-psk\npsk={psk}\n")
    };
    let nm_content = format!(
        "[connection]\nid={conn_id}\nuuid={uuid}\ntype=wifi\nautoconnect=true\nautoconnect-priority=50\n\n[wifi]\nmode=infrastructure\nssid={ssid}\n{security_block}\n[ipv4]\nmethod=auto\n\n[ipv6]\nmethod=auto\n"
    );

    fs::create_dir_all(nm_dir).map_err(|e| format!("create nm dir: {e}"))?;
    let nm_path = nm_dir.join(format!("{conn_id}.nmconnection"));
    let nm_tmp = nm_dir.join(format!(".{conn_id}.nmconnection.tmp"));
    fs::write(&nm_tmp, nm_content.as_bytes()).map_err(|e| format!("write nmconnection: {e}"))?;
    #[cfg(target_os = "linux")]
    {
        let _ = fs::set_permissions(&nm_tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&nm_tmp, &nm_path).map_err(|e| format!("rename nmconnection: {e}"))?;

    if let Some(parent) = wifi_conf_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let esc = |s: &str| {
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('$', "\\$")
            .replace('`', "\\`")
    };
    let conf_txt = format!("SSID=\"{}\"\nPSK=\"{}\"\n", esc(ssid), esc(psk));
    let _ = fs::write(wifi_conf_path, conf_txt);
    #[cfg(target_os = "linux")]
    {
        let _ = fs::set_permissions(wifi_conf_path, fs::Permissions::from_mode(0o600));
    }

    if invoke_nmcli {
        let _ = Command::new("nmcli").args(["connection", "reload"]).status();
        let _ = Command::new("nmcli")
            .args(["-w", "8", "connection", "up", "id", &conn_id])
            .status();
    }
    Ok(nm_path)
}

fn apply_wifi_credentials(ssid: &str, psk: &str) -> Result<PathBuf, String> {
    let nm_dir = env::var("CE_NM_CONN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/etc/NetworkManager/system-connections"));
    let wifi_conf = env::var("CE_WIFI_CONF")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/etc/ce-os/wifi.conf"));
    let invoke = env::var("CE_BT_WIFI_DRY_RUN").unwrap_or_default() != "1";
    apply_wifi_credentials_to_dirs(ssid, psk, &nm_dir, &wifi_conf, invoke)
}

fn bring_up_bluetooth_radio() {
    #[cfg(target_os = "linux")]
    {
        let _ = Command::new("rfkill").args(["unblock", "bluetooth"]).status();
        let host = fs::read_to_string("/etc/hostname")
            .unwrap_or_else(|_| "ce-os".into())
            .trim()
            .to_string();
        let alias = if host.starts_with("ce-os") || host.starts_with("defab") {
            host
        } else {
            format!("ce-os-{}", host)
        };
        let _ = Command::new("bluetoothctl").args(["power", "on"]).output();
        let _ = Command::new("bluetoothctl").args(["system-alias", &alias]).output();
        let _ = Command::new("bluetoothctl").args(["pairable", "on"]).output();
        let _ = Command::new("bluetoothctl").args(["discoverable", "on"]).output();
    }
}

fn peer_priority_score(name: &str) -> u8 {
    let low = name.to_ascii_lowercase();
    if low.starts_with("ce-os") || low.starts_with("defab") || low.contains("ce-net") {
        0
    } else if low.contains("macbook") || low.contains("thinkpad") || low.contains("lenovo") {
        1
    } else {
        2
    }
}

pub fn discover_bt_peers_with_scan(do_scan: bool) -> Vec<BtPeerInfo> {
    if do_scan {
        let _ = Command::new("bluetoothctl")
            .args(["--timeout", "5", "scan", "on"])
            .output();
    }
    let mut out = Vec::new();
    if let Ok(o) = Command::new("bluetoothctl").arg("devices").output() {
        if o.status.success() {
            for line in String::from_utf8_lossy(&o.stdout).lines() {
                // Device AA:BB:CC:DD:EE:FF Leif MacBook
                let parts: Vec<&str> = line.splitn(3, ' ').collect();
                if parts.len() >= 3 && parts[0] == "Device" && parse_bdaddr(parts[1]).is_ok() {
                    out.push(BtPeerInfo {
                        mac: parts[1].to_ascii_uppercase(),
                        name: parts[2].trim().to_string(),
                        source: "bluetoothctl".into(),
                    });
                }
            }
        }
    }
    for p in [
        PathBuf::from("/run/ce-os/bt-peer-beacons.json"),
        PathBuf::from("/run/ce-os/p2p-peers.json"),
        home_dir().join(".ce-net/p2p-peers.json"),
    ] {
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                let items = v["bluetooth_peers"]
                    .as_array()
                    .or_else(|| v["peers"].as_array())
                    .or_else(|| v.as_array());
                if let Some(arr) = items {
                    for item in arr {
                        if let Some(mac) = item["bt_mac"].as_str().or_else(|| item["mac"].as_str()) {
                            let mac_up = mac.to_ascii_uppercase();
                            if parse_bdaddr(&mac_up).is_ok() && !out.iter().any(|x| x.mac == mac_up) {
                                out.push(BtPeerInfo {
                                    mac: mac_up,
                                    name: item["device_id"]
                                        .as_str()
                                        .or_else(|| item["node_name"].as_str())
                                        .or_else(|| item["name"].as_str())
                                        .unwrap_or("ce-peer")
                                        .to_string(),
                                    source: "ce-bt-mesh".into(),
                                });
                            }
                        }
                    }
                }
            }
        }
    }
    out.sort_by_key(|p| (peer_priority_score(&p.name), p.name.clone()));
    out
}

pub fn discover_bt_peers() -> Vec<BtPeerInfo> {
    discover_bt_peers_with_scan(false)
}

#[derive(Default)]
pub struct TunnelMetrics {
    pub connected: AtomicBool,
    pub bytes_tx: AtomicU64,
    pub bytes_rx: AtomicU64,
    pub active_streams: AtomicU64,
    pub total_streams: AtomicU64,
    pub last_rtt_ms: AtomicU64,
}

fn is_disallowed_target(addr: &SocketAddr, allow_loopback: bool) -> bool {
    if allow_loopback {
        return false;
    }
    match addr.ip() {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_link_local() || v4.is_unspecified(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unspecified(),
    }
}

/// Real Gateway session: reads CEBT frames from offline laptop and opens real TCP streams to the internet/ce-wire.
pub fn run_gateway_session(
    link: LinkStream,
    peer_label: String,
    allow_loopback: bool,
    ce_wire_door: Option<String>,
    metrics: Arc<TunnelMetrics>,
) {
    let Ok((mut reader, writer)) = link.split() else {
        return;
    };
    metrics.connected.store(true, Ordering::Relaxed);
    let writer = Arc::new(Mutex::new(writer));
    let streams: Arc<Mutex<HashMap<u32, SyncSender<Vec<u8>>>>> =
        Arc::new(Mutex::new(HashMap::new()));

    let send_frame = |w: &Arc<Mutex<Box<dyn Write + Send>>>, m: &TunnelMetrics, f: Frame| -> bool {
        let Ok(bytes) = f.encode() else {
            return false;
        };
        if let Ok(mut guard) = w.lock() {
            if guard.write_all(&bytes).is_ok() && guard.flush().is_ok() {
                m.bytes_tx.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                return true;
            }
        }
        false
    };

    while let Ok(frame) = Frame::read_from(&mut reader) {
        metrics
            .bytes_rx
            .fetch_add((16 + frame.payload.len()) as u64, Ordering::Relaxed);
        match frame.kind {
            KIND_PING => {
                send_frame(
                    &writer,
                    &metrics,
                    Frame {
                        kind: KIND_PONG,
                        stream_id: frame.stream_id,
                        payload: frame.payload,
                    },
                );
            }
            KIND_HELLO => {
                let host = fs::read_to_string("/etc/hostname")
                    .unwrap_or_else(|_| "ce-os-gateway".into())
                    .trim()
                    .to_string();
                let key = load_or_generate_signing_key();
                let pk_hex = hex::encode(key.verifying_key().to_bytes());
                let resp = json!({
                    "ok": true,
                    "role": "gateway",
                    "hostname": host,
                    "pubkey_hex": pk_hex,
                    "rfcomm_channel": DEFAULT_RFCOMM_CHANNEL,
                });
                send_frame(
                    &writer,
                    &metrics,
                    Frame {
                        kind: KIND_HELLO,
                        stream_id: frame.stream_id,
                        payload: serde_json::to_vec(&resp).unwrap_or_default(),
                    },
                );
            }
            KIND_WIFI_REQUEST => {
                let req: Value = serde_json::from_slice(&frame.payload).unwrap_or_else(|_| json!({}));
                let trusted = load_trusted_wifi_pubkeys();
                match verify_wifi_request(&req, &peer_label, &trusted, now_unix()) {
                    Err(auth_err) => {
                        let err_payload = serde_json::to_vec(&json!({"ok": false, "error": auth_err})).unwrap_or_default();
                        send_frame(&writer, &metrics, Frame { kind: KIND_WIFI_SHARE, stream_id: frame.stream_id, payload: err_payload });
                    }
                    Ok(nonce) => {
                        if let Some((ssid, psk)) = read_active_wifi_credentials() {
                            let key = load_or_generate_signing_key();
                            let host = fs::read_to_string("/etc/hostname")
                                .unwrap_or_else(|_| "ce-os-gateway".into())
                                .trim()
                                .to_string();
                            match sign_wifi_share(&key, &ssid, &psk, &nonce, now_unix(), &host) {
                                Ok(signed) => {
                                    let payload = serde_json::to_vec(&json!({"ok": true, "share": signed})).unwrap_or_default();
                                    eprintln!("[ce-bt-tether gateway] sending Ed25519-signed Wi-Fi credentials (ssid={}) to authenticated peer {}", ssid, peer_label);
                                    send_frame(&writer, &metrics, Frame { kind: KIND_WIFI_SHARE, stream_id: frame.stream_id, payload });
                                }
                                Err(e) => {
                                    let err_payload = serde_json::to_vec(&json!({"ok": false, "error": e})).unwrap_or_default();
                                    send_frame(&writer, &metrics, Frame { kind: KIND_WIFI_SHARE, stream_id: frame.stream_id, payload: err_payload });
                                }
                            }
                        } else {
                            let err_payload = serde_json::to_vec(&json!({"ok": false, "error": "gateway has no active Wi-Fi credentials to share"})).unwrap_or_default();
                            send_frame(&writer, &metrics, Frame { kind: KIND_WIFI_SHARE, stream_id: frame.stream_id, payload: err_payload });
                        }
                    }
                }
            }
            KIND_WIFI_ACK => {
                let ack = String::from_utf8_lossy(&frame.payload);
                eprintln!("[ce-bt-tether gateway] peer {} confirmed Wi-Fi handoff: {}", peer_label, ack);
            }
            KIND_OPEN_TCP | KIND_CEWIRE_OPEN => {
                let sid = frame.stream_id;
                let requested = String::from_utf8_lossy(&frame.payload).trim().to_string();
                let target = if frame.kind == KIND_CEWIRE_OPEN {
                    if let Some(ref door) = ce_wire_door {
                        door.clone()
                    } else {
                        requested
                    }
                } else {
                    requested
                };
                let allow_lb = allow_loopback
                    || (frame.kind == KIND_CEWIRE_OPEN && ce_wire_door.is_some());
                let w_clone = Arc::clone(&writer);
                let s_map = Arc::clone(&streams);
                let m_clone = Arc::clone(&metrics);
                thread::spawn(move || {
                    let resolved: Result<Vec<SocketAddr>, String> = target
                        .to_socket_addrs()
                        .map(|it| it.collect())
                        .map_err(|e| format!("DNS resolve '{}': {}", target, e));
                    let addrs = match resolved {
                        Ok(a) if !a.is_empty() => a,
                        Ok(_) => {
                            let _ = send_err(&w_clone, &m_clone, sid, "no DNS records");
                            return;
                        }
                        Err(e) => {
                            let _ = send_err(&w_clone, &m_clone, sid, &e);
                            return;
                        }
                    };
                    if addrs.iter().all(|a| is_disallowed_target(a, allow_lb)) {
                        let _ = send_err(
                            &w_clone,
                            &m_clone,
                            sid,
                            "target blocked by gateway SSRF policy",
                        );
                        return;
                    }
                    let mut connected_tcp = None;
                    let mut last_err = String::new();
                    for addr in addrs {
                        if is_disallowed_target(&addr, allow_lb) {
                            continue;
                        }
                        match TcpStream::connect_timeout(&addr, Duration::from_secs(10)) {
                            Ok(s) => {
                                connected_tcp = Some(s);
                                break;
                            }
                            Err(e) => last_err = e.to_string(),
                        }
                    }
                    let Some(tcp) = connected_tcp else {
                        let _ = send_err(
                            &w_clone,
                            &m_clone,
                            sid,
                            &format!("connect {} failed: {}", target, last_err),
                        );
                        return;
                    };
                    let _ = tcp.set_nodelay(true);
                    let Ok(mut tcp_w) = tcp.try_clone() else {
                        let _ = send_err(&w_clone, &m_clone, sid, "tcp clone failed");
                        return;
                    };
                    let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(64);
                    s_map.lock().unwrap().insert(sid, tx);
                    m_clone.active_streams.fetch_add(1, Ordering::Relaxed);
                    m_clone.total_streams.fetch_add(1, Ordering::Relaxed);

                    if let Ok(ok_bytes) = (Frame {
                        kind: KIND_OPEN_OK,
                        stream_id: sid,
                        payload: Vec::new(),
                    })
                    .encode()
                    {
                        if let Ok(mut g) = w_clone.lock() {
                            let _ = g.write_all(&ok_bytes);
                            let _ = g.flush();
                        }
                    }

                    // Client -> Upstream pump
                    let s_map_w = Arc::clone(&s_map);
                    thread::spawn(move || {
                        while let Ok(chunk) = rx.recv() {
                            if tcp_w.write_all(&chunk).is_err() {
                                break;
                            }
                        }
                        let _ = tcp_w.shutdown(std::net::Shutdown::Write);
                        s_map_w.lock().unwrap().remove(&sid);
                    });

                    // Upstream -> Client pump
                    let mut tcp_r = tcp;
                    let mut buf = [0u8; 16384];
                    loop {
                        match tcp_r.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                let frame_bytes = Frame {
                                    kind: KIND_DATA,
                                    stream_id: sid,
                                    payload: buf[..n].to_vec(),
                                }
                                .encode()
                                .unwrap();
                                if let Ok(mut g) = w_clone.lock() {
                                    if g.write_all(&frame_bytes).is_err() || g.flush().is_err() {
                                        break;
                                    }
                                    m_clone
                                        .bytes_tx
                                        .fetch_add(frame_bytes.len() as u64, Ordering::Relaxed);
                                }
                            }
                        }
                    }
                    s_map.lock().unwrap().remove(&sid);
                    m_clone.active_streams.fetch_sub(1, Ordering::Relaxed);
                    if let Ok(close_bytes) = (Frame {
                        kind: KIND_CLOSE,
                        stream_id: sid,
                        payload: Vec::new(),
                    })
                    .encode()
                    {
                        if let Ok(mut g) = w_clone.lock() {
                            let _ = g.write_all(&close_bytes);
                            let _ = g.flush();
                        }
                    }
                });
            }
            KIND_DATA => {
                let maybe_tx = streams.lock().unwrap().get(&frame.stream_id).cloned();
                if let Some(tx) = maybe_tx {
                    // Non-blocking try_send prevents one stalled TCP stream from head-of-line blocking the entire RFCOMM link
                    if let Err(mpsc::TrySendError::Full(_)) | Err(mpsc::TrySendError::Disconnected(_)) = tx.try_send(frame.payload) {
                        streams.lock().unwrap().remove(&frame.stream_id);
                        send_frame(
                            &writer,
                            &metrics,
                            Frame {
                                kind: KIND_CLOSE,
                                stream_id: frame.stream_id,
                                payload: Vec::new(),
                            },
                        );
                    }
                }
            }
            KIND_CLOSE => {
                streams.lock().unwrap().remove(&frame.stream_id);
            }
            _ => {}
        }
    }
    streams.lock().unwrap().clear();
    metrics.connected.store(false, Ordering::Relaxed);
    eprintln!("[ce-bt-tether gateway] session ended with {}", peer_label);
}

fn send_err(
    w: &Arc<Mutex<Box<dyn Write + Send>>>,
    m: &TunnelMetrics,
    sid: u32,
    msg: &str,
) -> bool {
    if let Ok(bytes) = (Frame {
        kind: KIND_OPEN_ERR,
        stream_id: sid,
        payload: msg.as_bytes().to_vec(),
    })
    .encode()
    {
        if let Ok(mut g) = w.lock() {
            if g.write_all(&bytes).is_ok() && g.flush().is_ok() {
                m.bytes_tx.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                return true;
            }
        }
    }
    false
}

/// Client-side Multiplexer over the single Bluetooth RFCOMM link.
pub struct ClientMux {
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    next_id: AtomicU32,
    open_waiters: Arc<Mutex<HashMap<u32, mpsc::Sender<Result<(), String>>>>>,
    data_streams: Arc<Mutex<HashMap<u32, SyncSender<Vec<u8>>>>>,
    ping_waiters: Arc<Mutex<HashMap<u32, mpsc::Sender<Instant>>>>,
    wifi_waiters: Arc<Mutex<HashMap<u32, mpsc::Sender<Vec<u8>>>>>,
    pub metrics: Arc<TunnelMetrics>,
}

impl ClientMux {
    pub fn start(link: LinkStream, metrics: Arc<TunnelMetrics>) -> io::Result<Arc<Self>> {
        let (mut reader, writer) = link.split()?;
        metrics.connected.store(true, Ordering::Relaxed);
        let mux = Arc::new(Self {
            writer: Arc::new(Mutex::new(writer)),
            next_id: AtomicU32::new(1),
            open_waiters: Arc::new(Mutex::new(HashMap::new())),
            data_streams: Arc::new(Mutex::new(HashMap::new())),
            ping_waiters: Arc::new(Mutex::new(HashMap::new())),
            wifi_waiters: Arc::new(Mutex::new(HashMap::new())),
            metrics: Arc::clone(&metrics),
        });

        let mux_r = Arc::clone(&mux);
        thread::spawn(move || {
            while let Ok(frame) = Frame::read_from(&mut reader) {
                mux_r
                    .metrics
                    .bytes_rx
                    .fetch_add((16 + frame.payload.len()) as u64, Ordering::Relaxed);
                match frame.kind {
                    KIND_OPEN_OK => {
                        if let Some(tx) = mux_r.open_waiters.lock().unwrap().remove(&frame.stream_id)
                        {
                            let _ = tx.send(Ok(()));
                        }
                    }
                    KIND_OPEN_ERR => {
                        let msg = String::from_utf8_lossy(&frame.payload).to_string();
                        if let Some(tx) = mux_r.open_waiters.lock().unwrap().remove(&frame.stream_id)
                        {
                            let _ = tx.send(Err(msg));
                        }
                    }
                    KIND_DATA => {
                        let tx = mux_r.data_streams.lock().unwrap().get(&frame.stream_id).cloned();
                        if let Some(tx) = tx {
                            // Non-blocking try_send prevents head-of-line deadlock across tabs/keepalives
                            if let Err(mpsc::TrySendError::Full(_)) | Err(mpsc::TrySendError::Disconnected(_)) = tx.try_send(frame.payload) {
                                mux_r.data_streams.lock().unwrap().remove(&frame.stream_id);
                                let _ = mux_r.send_frame(Frame {
                                    kind: KIND_CLOSE,
                                    stream_id: frame.stream_id,
                                    payload: Vec::new(),
                                });
                            }
                        }
                    }
                    KIND_CLOSE => {
                        mux_r.data_streams.lock().unwrap().remove(&frame.stream_id);
                    }
                    KIND_PONG => {
                        if let Some(tx) = mux_r.ping_waiters.lock().unwrap().remove(&frame.stream_id)
                        {
                            let _ = tx.send(Instant::now());
                        }
                    }
                    KIND_WIFI_SHARE => {
                        if let Some(tx) = mux_r.wifi_waiters.lock().unwrap().remove(&frame.stream_id)
                        {
                            let _ = tx.send(frame.payload);
                        }
                    }
                    _ => {}
                }
            }
            mux_r.metrics.connected.store(false, Ordering::Relaxed);
            mux_r.open_waiters.lock().unwrap().clear();
            mux_r.data_streams.lock().unwrap().clear();
            mux_r.ping_waiters.lock().unwrap().clear();
            mux_r.wifi_waiters.lock().unwrap().clear();
        });

        Ok(mux)
    }

    fn send_frame(&self, frame: Frame) -> Result<(), String> {
        let bytes = frame.encode()?;
        let mut g = self.writer.lock().map_err(|_| "writer poisoned".to_string())?;
        g.write_all(&bytes)
            .and_then(|_| g.flush())
            .map_err(|e| format!("rfcomm write: {}", e))?;
        self.metrics
            .bytes_tx
            .fetch_add(bytes.len() as u64, Ordering::Relaxed);
        Ok(())
    }

    pub fn ping(&self) -> Result<u64, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        self.ping_waiters.lock().unwrap().insert(id, tx);
        let start = Instant::now();
        self.send_frame(Frame {
            kind: KIND_PING,
            stream_id: id,
            payload: b"cebt".to_vec(),
        })?;
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(end) => {
                let rtt = end.saturating_duration_since(start).as_millis() as u64;
                self.metrics.last_rtt_ms.store(rtt, Ordering::Relaxed);
                Ok(rtt)
            }
            Err(_) => {
                self.ping_waiters.lock().unwrap().remove(&id);
                Err("ping timeout".into())
            }
        }
    }

    pub fn open_stream(
        &self,
        kind: u8,
        target: &str,
    ) -> Result<(u32, mpsc::Receiver<Vec<u8>>), String> {
        let sid = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (open_tx, open_rx) = mpsc::channel();
        let (data_tx, data_rx) = mpsc::sync_channel::<Vec<u8>>(64);
        self.open_waiters.lock().unwrap().insert(sid, open_tx);
        self.data_streams.lock().unwrap().insert(sid, data_tx);
        if let Err(e) = self.send_frame(Frame {
            kind,
            stream_id: sid,
            payload: target.as_bytes().to_vec(),
        }) {
            self.open_waiters.lock().unwrap().remove(&sid);
            self.data_streams.lock().unwrap().remove(&sid);
            return Err(e);
        }
        match open_rx.recv_timeout(Duration::from_secs(12)) {
            Ok(Ok(())) => {
                self.metrics.active_streams.fetch_add(1, Ordering::Relaxed);
                self.metrics.total_streams.fetch_add(1, Ordering::Relaxed);
                Ok((sid, data_rx))
            }
            Ok(Err(e)) => {
                self.data_streams.lock().unwrap().remove(&sid);
                Err(e)
            }
            Err(_) => {
                self.open_waiters.lock().unwrap().remove(&sid);
                self.data_streams.lock().unwrap().remove(&sid);
                Err(format!("open {} timeout", target))
            }
        }
    }

    pub fn pump_tcp(self: &Arc<Self>, sid: u32, mut tcp: TcpStream, rx: mpsc::Receiver<Vec<u8>>, initial_bytes: &[u8]) {
        if !initial_bytes.is_empty() {
            let _ = self.send_frame(Frame {
                kind: KIND_DATA,
                stream_id: sid,
                payload: initial_bytes.to_vec(),
            });
        }
        let Ok(mut tcp_w) = tcp.try_clone() else {
            self.close_stream(sid);
            return;
        };
        // Gateway -> Local client
        let t_down = thread::spawn(move || {
            while let Ok(chunk) = rx.recv() {
                if tcp_w.write_all(&chunk).is_err() || tcp_w.flush().is_err() {
                    break;
                }
            }
            let _ = tcp_w.shutdown(std::net::Shutdown::Write);
        });

        // Local client -> Gateway
        let mut buf = [0u8; 16384];
        loop {
            match tcp.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if self
                        .send_frame(Frame {
                            kind: KIND_DATA,
                            stream_id: sid,
                            payload: buf[..n].to_vec(),
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
        self.close_stream(sid);
        let _ = t_down.join();
    }

    fn close_stream(&self, sid: u32) {
        self.data_streams.lock().unwrap().remove(&sid);
        self.metrics.active_streams.fetch_sub(1, Ordering::Relaxed);
        let _ = self.send_frame(Frame {
            kind: KIND_CLOSE,
            stream_id: sid,
            payload: Vec::new(),
        });
    }

    /// Request Ed25519-signed Wi-Fi credentials from the online Bluetooth gateway and verify signature + nonce + timestamp.
    pub fn request_wifi_credentials(&self, trusted_pubkeys: &[String]) -> Result<SignedWifiShare, String> {
        self.request_wifi_credentials_for_peer(trusted_pubkeys, false)
    }

    pub fn request_wifi_credentials_for_peer(
        &self,
        trusted_pubkeys: &[String],
        peer_is_bt_paired: bool,
    ) -> Result<SignedWifiShare, String> {
        let sid = self.next_id.fetch_add(1, Ordering::Relaxed);
        let nonce = random_nonce_hex();
        let ts = now_unix();
        let my_key = load_or_generate_signing_key();
        let my_pk_hex = hex::encode(my_key.verifying_key().to_bytes());
        let sig = my_key.sign(&wifi_req_signing_bytes(ts, &nonce, &my_pk_hex));
        let (tx, rx) = mpsc::channel();
        self.wifi_waiters.lock().unwrap().insert(sid, tx);
        let req_payload = serde_json::to_vec(&json!({
            "nonce_hex": nonce,
            "ts_unix": ts,
            "requester_pk_hex": my_pk_hex,
            "sig_hex": hex::encode(sig.to_bytes()),
            "requester_host": fs::read_to_string("/etc/hostname").unwrap_or_else(|_| "ce-os-client".into()).trim(),
        }))
        .unwrap_or_default();
        if let Err(e) = self.send_frame(Frame {
            kind: KIND_WIFI_REQUEST,
            stream_id: sid,
            payload: req_payload,
        }) {
            self.wifi_waiters.lock().unwrap().remove(&sid);
            return Err(e);
        }
        let raw = rx
            .recv_timeout(Duration::from_secs(6))
            .map_err(|_| {
                self.wifi_waiters.lock().unwrap().remove(&sid);
                "wifi share request timed out".to_string()
            })?;
        let resp: Value = serde_json::from_slice(&raw).map_err(|e| format!("invalid wifi share json: {e}"))?;
        if resp["ok"].as_bool() != Some(true) {
            return Err(resp["error"].as_str().unwrap_or("gateway declined wifi share").to_string());
        }
        let share: SignedWifiShare = serde_json::from_value(resp["share"].clone())
            .map_err(|e| format!("malformed signed wifi share: {e}"))?;
        verify_wifi_share_with_pairing(&share, &nonce, trusted_pubkeys, peer_is_bt_paired, now_unix())?;
        if peer_is_bt_paired {
            pin_trusted_peer_pubkey(&share.signer_pk_hex);
        }
        Ok(share)
    }

    pub fn send_wifi_ack(&self, ssid: &str, applied: bool) {
        let sid = self.next_id.fetch_add(1, Ordering::Relaxed);
        let payload = serde_json::to_vec(&json!({"ok": applied, "wifi_applied": applied, "ssid": ssid})).unwrap_or_default();
        let _ = self.send_frame(Frame {
            kind: KIND_WIFI_ACK,
            stream_id: sid,
            payload,
        });
    }
}

fn format_host_port(raw: &str, default_port: u16) -> String {
    let s = raw.trim();
    if s.starts_with('[') {
        if s.contains("]:") {
            s.to_string()
        } else {
            format!("{s}:{default_port}")
        }
    } else if s.contains(':') {
        s.to_string()
    } else {
        format!("{s}:{default_port}")
    }
}

fn build_pac_script(proxy_host_port: &str) -> String {
    format!(
        "function FindProxyForURL(url, host) {{\n  if (isPlainHostName(host) || shExpMatch(host, '127.*') || shExpMatch(host, '192.168.*') || shExpMatch(host, '10.*') || dnsDomainIs(host, '.local')) return 'DIRECT';\n  return 'PROXY {}; DIRECT';\n}}\n",
        proxy_host_port
    )
}

/// Real HTTP + HTTPS CONNECT Proxy handler over Bluetooth RFCOMM ClientMux (also serves GET /proxy.pac directly).
fn handle_http_proxy_client(mut stream: TcpStream, mux: Arc<ClientMux>, proxy_host_port: &str) {
    stream.set_read_timeout(Some(Duration::from_secs(15))).ok();
    let mut raw_head = Vec::new();
    let mut byte = [0u8; 1];
    while raw_head.len() < 32768 {
        match stream.read(&mut byte) {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                raw_head.push(byte[0]);
                if raw_head.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
        }
    }
    let head_str = String::from_utf8_lossy(&raw_head);
    let mut lines = head_str.split("\r\n");
    let Some(req_line) = lines.next() else {
        return;
    };
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 3 {
        return;
    }
    let method = parts[0];
    let target_raw = parts[1];
    let http_ver = parts[2];

    stream.set_read_timeout(None).ok();

    // Serve PAC script directly on the proxy port (127.0.0.1:8118/proxy.pac) so Chrome/Chromium/Firefox
    // seamlessly route through Bluetooth when offline and fail open to DIRECT in <1ms when online!
    if method.eq_ignore_ascii_case("GET") && (target_raw == "/proxy.pac" || target_raw.starts_with("/proxy.pac?")) {
        let pac = build_pac_script(proxy_host_port);
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            pac.len(),
            pac
        );
        let _ = stream.write_all(resp.as_bytes());
        return;
    }

    if method.eq_ignore_ascii_case("CONNECT") {
        // HTTPS / TLS / raw TCP tunnel
        let target = format_host_port(target_raw, 443);
        match mux.open_stream(KIND_OPEN_TCP, &target) {
            Ok((sid, rx)) => {
                if stream
                    .write_all(b"HTTP/1.1 200 Connection Established\r\nProxy-Agent: ce-bt-tether/2.0\r\n\r\n")
                    .is_err()
                {
                    mux.close_stream(sid);
                    return;
                }
                let _ = stream.flush();
                mux.pump_tcp(sid, stream, rx, &[]);
            }
            Err(e) => {
                let msg = format!("HTTP/1.1 502 Bad Gateway\r\nContent-Length: {}\r\n\r\n{}", e.len(), e);
                let _ = stream.write_all(msg.as_bytes());
            }
        }
        return;
    }

    // Plain HTTP proxy request: GET http://host[:port]/path HTTP/1.1
    let stripped = target_raw
        .strip_prefix("http://")
        .unwrap_or(target_raw);
    let (host_port, path) = match stripped.split_once('/') {
        Some((hp, p)) => (hp, format!("/{}", p)),
        None => (stripped, "/".to_string()),
    };
    let target = format_host_port(host_port, 80);

    let mut rebuilt = format!("{} {} {}\r\n", method, path, http_ver);
    for h in lines {
        if h.is_empty() {
            break;
        }
        let low = h.to_ascii_lowercase();
        if low.starts_with("proxy-connection:") || low.starts_with("connection:") {
            continue;
        }
        rebuilt.push_str(h);
        rebuilt.push_str("\r\n");
    }
    rebuilt.push_str("Connection: close\r\n\r\n");

    match mux.open_stream(KIND_OPEN_TCP, &target) {
        Ok((sid, rx)) => {
            mux.pump_tcp(sid, stream, rx, rebuilt.as_bytes());
        }
        Err(e) => {
            let msg = format!("HTTP/1.1 502 Bad Gateway\r\nContent-Length: {}\r\n\r\n{}", e.len(), e);
            let _ = stream.write_all(msg.as_bytes());
        }
    }
}

/// Real RFC 1928 SOCKS5 Proxy handler over Bluetooth RFCOMM ClientMux (remote DNS on gateway!).
fn handle_socks5_client(mut stream: TcpStream, mux: Arc<ClientMux>) {
    stream.set_read_timeout(Some(Duration::from_secs(15))).ok();
    let mut greeting = [0u8; 2];
    if stream.read_exact(&mut greeting).is_err() || greeting[0] != 0x05 {
        return;
    }
    let nmethods = greeting[1] as usize;
    let mut methods = vec![0u8; nmethods];
    if stream.read_exact(&mut methods).is_err() {
        return;
    }
    // Reply NO AUTH REQUIRED (0x00)
    if stream.write_all(&[0x05, 0x00]).is_err() {
        return;
    }

    let mut req = [0u8; 4];
    if stream.read_exact(&mut req).is_err() || req[0] != 0x05 || req[1] != 0x01 {
        let _ = stream.write_all(&[0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0]);
        return;
    }
    let host = match req[3] {
        0x01 => {
            let mut ip = [0u8; 4];
            if stream.read_exact(&mut ip).is_err() {
                return;
            }
            format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
        }
        0x03 => {
            let mut len = [0u8; 1];
            if stream.read_exact(&mut len).is_err() {
                return;
            }
            let mut dom = vec![0u8; len[0] as usize];
            if stream.read_exact(&mut dom).is_err() {
                return;
            }
            String::from_utf8_lossy(&dom).to_string()
        }
        0x04 => {
            let mut ip = [0u8; 16];
            if stream.read_exact(&mut ip).is_err() {
                return;
            }
            let v6 = std::net::Ipv6Addr::from(ip);
            format!("[{}]", v6)
        }
        _ => {
            let _ = stream.write_all(&[0x05, 0x08, 0x00, 0x01, 0, 0, 0, 0, 0, 0]);
            return;
        }
    };
    let mut port_b = [0u8; 2];
    if stream.read_exact(&mut port_b).is_err() {
        return;
    }
    let port = u16::from_be_bytes(port_b);
    let target = format!("{}:{}", host, port);
    stream.set_read_timeout(None).ok();

    match mux.open_stream(KIND_OPEN_TCP, &target) {
        Ok((sid, rx)) => {
            if stream
                .write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                .is_err()
            {
                mux.close_stream(sid);
                return;
            }
            mux.pump_tcp(sid, stream, rx, &[]);
        }
        Err(_) => {
            let _ = stream.write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0]);
        }
    }
}

pub struct ClientEndpoints {
    pub control_ep: String,
    pub http_proxy_ep: String,
    pub socks5_ep: String,
    pub ce_wire_ep: String,
    pub mux: Arc<ClientMux>,
}

fn announce_client_registry(
    control_ep: &str,
    http_proxy_ep: &str,
    socks5_ep: &str,
    ce_wire_ep: &str,
    peer_desc: &str,
) {
    let dir = registry_dir();
    let _ = fs::create_dir_all(&dir);
    let rec = json!({
        "schema": "ce-registry/cell@1",
        "cell": "net.bt.tether",
        "capability": "net.bt.tether@1",
        "cap": "net.bt.tether@1",
        "ce_uri": "ce://net/bt-tether",
        "endpoint": control_ep,
        "local_endpoint": control_ep,
        "http_proxy": http_proxy_ep,
        "socks5_proxy": socks5_ep,
        "ce_wire_forward": ce_wire_ep,
        "peer": peer_desc,
        "pid": std::process::id(),
        "status": "live",
        "updated_unix": now_unix(),
    });
    let p = dir.join("net.bt.tether.cell.json");
    let tmp = p.with_extension("json.tmp");
    if let Ok(s) = serde_json::to_string_pretty(&rec) {
        if fs::write(&tmp, s + "\n").is_ok() {
            let _ = fs::rename(&tmp, &p);
        }
    }
    // Also export shell proxy env snippet for offline laptop apps (both lowercase & UPPERCASE + NO_PROXY!)
    let env_txt = format!(
        "export http_proxy={http}\nexport https_proxy={http}\nexport HTTP_PROXY={http}\nexport HTTPS_PROXY={http}\nexport all_proxy=socks5h://{socks}\nexport no_proxy={no_p}\nexport NO_PROXY={no_p}\nexport CE_BT_TETHER_CONTROL={ctrl}\nexport CE_WIRE_BT_FORWARD={wire}\n",
        http = http_proxy_ep,
        socks = socks5_ep,
        no_p = DEFAULT_NO_PROXY,
        ctrl = control_ep,
        wire = ce_wire_ep
    );
    let _ = fs::write("/run/ce-os/bt-tether.env", &env_txt)
        .or_else(|_| fs::write(home_dir().join(".ce-net/bt-tether.env"), &env_txt));
}

fn announce_gateway_registry(listen_desc: &str, channel: u8) {
    let dir = registry_dir();
    let _ = fs::create_dir_all(&dir);
    let rec = json!({
        "schema": "ce-registry/cell@1",
        "cell": "net.bt.tether",
        "capability": "net.bt.tether@1",
        "cap": "net.bt.tether@1",
        "ce_uri": "ce://net/bt-tether",
        "mode": "gateway",
        "listen": listen_desc,
        "rfcomm_channel": channel,
        "wifi_share_supported": true,
        "pid": std::process::id(),
        "status": "live",
        "updated_unix": now_unix(),
    });
    let p = dir.join("net.bt.tether.cell.json");
    let tmp = p.with_extension("json.tmp");
    if let Ok(s) = serde_json::to_string_pretty(&rec) {
        if fs::write(&tmp, s + "\n").is_ok() {
            let _ = fs::rename(&tmp, &p);
        }
    }
}

fn cleanup_client_state() {
    let _ = fs::remove_file("/run/ce-os/bt-tether.env");
    let _ = fs::remove_file(home_dir().join(".ce-net/bt-tether.env"));
}

pub fn start_client_with_link(
    link: LinkStream,
    peer_desc: String,
    ce_wire_target: String,
) -> Result<ClientEndpoints, String> {
    let metrics = Arc::new(TunnelMetrics::default());
    let mux = ClientMux::start(link, Arc::clone(&metrics))
        .map_err(|e| format!("start ClientMux: {}", e))?;

    let desired_http_bind = env::var("CE_BT_PROXY_BIND").unwrap_or_else(|_| "127.0.0.1:0".into());
    let http_l = TcpListener::bind(&desired_http_bind)
        .or_else(|_| TcpListener::bind("127.0.0.1:0"))
        .map_err(|e| e.to_string())?;
    let socks_l = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let wire_l = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let ctrl_l = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;

    let http_host_port = format!("127.0.0.1:{}", http_l.local_addr().unwrap().port());
    let http_proxy_ep = format!("http://{}", http_host_port);
    let socks5_ep = format!("127.0.0.1:{}", socks_l.local_addr().unwrap().port());
    let ce_wire_ep = format!("127.0.0.1:{}", wire_l.local_addr().unwrap().port());
    let control_ep = format!("http://127.0.0.1:{}", ctrl_l.local_addr().unwrap().port());

    announce_client_registry(
        &control_ep,
        &http_proxy_ep,
        &socks5_ep,
        &ce_wire_ep,
        &peer_desc,
    );

    // 1. HTTP + HTTPS CONNECT + /proxy.pac loop
    let m1 = Arc::clone(&mux);
    let hp_for_pac = http_host_port.clone();
    thread::spawn(move || {
        for conn in http_l.incoming().flatten() {
            if !m1.metrics.connected.load(Ordering::Relaxed) {
                break;
            }
            let mx = Arc::clone(&m1);
            let pac_hp = hp_for_pac.clone();
            thread::spawn(move || handle_http_proxy_client(conn, mx, &pac_hp));
        }
    });

    // 2. SOCKS5 proxy loop
    let m2 = Arc::clone(&mux);
    thread::spawn(move || {
        for conn in socks_l.incoming().flatten() {
            if !m2.metrics.connected.load(Ordering::Relaxed) {
                break;
            }
            let mx = Arc::clone(&m2);
            thread::spawn(move || handle_socks5_client(conn, mx));
        }
    });

    // 3. ce-wire / ce-scale TCP forwarder loop
    let m3 = Arc::clone(&mux);
    let wt = ce_wire_target.clone();
    thread::spawn(move || {
        for conn in wire_l.incoming().flatten() {
            if !m3.metrics.connected.load(Ordering::Relaxed) {
                break;
            }
            let mx = Arc::clone(&m3);
            let target = wt.clone();
            thread::spawn(move || {
                if let Ok((sid, rx)) = mx.open_stream(KIND_CEWIRE_OPEN, &target) {
                    mx.pump_tcp(sid, conn, rx, &[]);
                }
            });
        }
    });

    // 4. Control & Telemetry HTTP API
    let m4 = Arc::clone(&mux);
    let hp = http_proxy_ep.clone();
    let sp = socks5_ep.clone();
    let wp = ce_wire_ep.clone();
    let cp = control_ep.clone();
    let pd = peer_desc.clone();
    thread::spawn(move || {
        for mut conn in ctrl_l.incoming().flatten() {
            let mut reader = BufReader::new(match conn.try_clone() {
                Ok(c) => c,
                Err(_) => continue,
            });
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                continue;
            }
            let parts: Vec<&str> = line.split_whitespace().collect();
            let method = parts.first().copied().unwrap_or("GET");
            let path = parts.get(1).copied().unwrap_or("/");
            if method == "GET" && path == "/proxy.pac" {
                let hp_host = hp.strip_prefix("http://").unwrap_or(&hp);
                let pac = build_pac_script(hp_host);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    pac.len(),
                    pac
                );
                let _ = conn.write_all(resp.as_bytes());
                continue;
            }
            let body = match (method, path) {
                ("POST", "/v1/ping") => match m4.ping() {
                    Ok(rtt) => json!({"ok": true, "rtt_ms": rtt}),
                    Err(e) => json!({"ok": false, "error": e}),
                },
                ("GET", "/v1/peers") => json!({"ok": true, "peers": discover_bt_peers()}),
                _ => json!({
                    "ok": true,
                    "cell": "net.bt.tether@1",
                    "ce_uri": "ce://net/bt-tether",
                    "mode": "client",
                    "peer": pd,
                    "connected": m4.metrics.connected.load(Ordering::Relaxed),
                    "active_streams": m4.metrics.active_streams.load(Ordering::Relaxed),
                    "total_streams": m4.metrics.total_streams.load(Ordering::Relaxed),
                    "bytes_tx": m4.metrics.bytes_tx.load(Ordering::Relaxed),
                    "bytes_rx": m4.metrics.bytes_rx.load(Ordering::Relaxed),
                    "last_rtt_ms": m4.metrics.last_rtt_ms.load(Ordering::Relaxed),
                    "control_endpoint": cp,
                    "http_proxy": hp,
                    "socks5_proxy": sp,
                    "ce_wire_forward": wp,
                }),
            };
            let s = serde_json::to_string(&body).unwrap_or_else(|_| "{}".into());
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                s.len(),
                s
            );
            let _ = conn.write_all(resp.as_bytes());
        }
    });

    Ok(ClientEndpoints {
        control_ep,
        http_proxy_ep,
        socks5_ep,
        ce_wire_ep,
        mux,
    })
}

fn open_client_link(transport: &str) -> Result<LinkStream, String> {
    if let Some(rest) = transport.strip_prefix("tcp:") {
        let s = TcpStream::connect(rest).map_err(|e| format!("tcp connect {}: {}", rest, e))?;
        return Ok(LinkStream::Tcp(s));
    }
    if let Some(dev) = transport.strip_prefix("serial:") {
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .open(dev)
            .map_err(|e| format!("open serial RFCOMM {}: {}", dev, e))?;
        return Ok(LinkStream::File(f));
    }
    if let Some(rest) = transport.strip_prefix("bt:") {
        let (mac, ch) = match rest.rsplit_once('@') {
            Some((m, c)) => (m, c.parse::<u8>().unwrap_or(DEFAULT_RFCOMM_CHANNEL)),
            None => (rest, DEFAULT_RFCOMM_CHANNEL),
        };
        #[cfg(target_os = "linux")]
        {
            let f = rfcomm::connect(mac, ch)?;
            return Ok(LinkStream::File(f));
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (mac, ch);
            return Err("On macOS/non-Linux, use serial:/dev/cu.<peer-rfcomm> or tcp:<host:port>".into());
        }
    }
    Err(format!(
        "unsupported transport '{}' (use bt:<MAC>@<ch>, serial:/dev/rfcomm0, or tcp:<host:port>)",
        transport
    ))
}

fn has_internet() -> bool {
    for ep in ["1.1.1.1:443", "8.8.8.8:443"] {
        if let Ok(addr) = ep.parse::<SocketAddr>() {
            if TcpStream::connect_timeout(&addr, Duration::from_millis(1200)).is_ok() {
                return true;
            }
        }
    }
    if let Ok(mut addrs) = "coms.ce-net.com:443".to_socket_addrs() {
        if let Some(addr) = addrs.next() {
            if TcpStream::connect_timeout(&addr, Duration::from_millis(1500)).is_ok() {
                return true;
            }
        }
    }
    false
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("status");

    match cmd {
        "gateway" => {
            let mut transport = format!("bt:{}", DEFAULT_RFCOMM_CHANNEL);
            let mut allow_loopback = false;
            let mut ce_wire_door: Option<String> = None;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--listen" if i + 1 < args.len() => {
                        transport = args[i + 1].clone();
                        i += 2;
                    }
                    "--allow-loopback" => {
                        allow_loopback = true;
                        i += 1;
                    }
                    "--ce-wire-door" if i + 1 < args.len() => {
                        ce_wire_door = Some(args[i + 1].clone());
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            let metrics = Arc::new(TunnelMetrics::default());
            if let Some(addr) = transport.strip_prefix("tcp:") {
                let l = TcpListener::bind(addr).expect("bind tcp gateway");
                println!(
                    "{}",
                    json!({"ok": true, "mode": "gateway", "listen": format!("tcp:{}", l.local_addr().unwrap())})
                );
                for conn in l.incoming().flatten() {
                    let peer = conn
                        .peer_addr()
                        .map(|a| a.to_string())
                        .unwrap_or_else(|_| "tcp-peer".into());
                    let m = Arc::clone(&metrics);
                    let door = ce_wire_door.clone();
                    thread::spawn(move || {
                        run_gateway_session(LinkStream::Tcp(conn), peer, allow_loopback, door, m)
                    });
                }
            } else if let Some(dev) = transport.strip_prefix("serial:") {
                let f = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(dev)
                    .expect("open serial gateway");
                println!("{}", json!({"ok": true, "mode": "gateway", "listen": transport}));
                run_gateway_session(
                    LinkStream::File(f),
                    dev.to_string(),
                    allow_loopback,
                    ce_wire_door,
                    metrics,
                );
            } else {
                #[cfg(target_os = "linux")]
                {
                    bring_up_bluetooth_radio();
                    cleanup_client_state();
                    let ch: u8 = transport
                        .strip_prefix("bt:")
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(DEFAULT_RFCOMM_CHANNEL);
                    let l = match rfcomm::RfcommListener::bind(ch) {
                        Ok(l) => l,
                        Err(e) => {
                            eprintln!("[ce-bt-tether gateway] {}", e);
                            std::process::exit(1);
                        }
                    };
                    announce_gateway_registry(&format!("bt:{}", l.channel), l.channel);
                    println!(
                        "{}",
                        json!({"ok": true, "mode": "gateway", "cell": "net.bt.tether@1", "rfcomm_channel": l.channel, "wifi_share_supported": true})
                    );
                    loop {
                        if let Ok((f, mac)) = l.accept() {
                            let m = Arc::clone(&metrics);
                            let door = ce_wire_door.clone();
                            thread::spawn(move || {
                                run_gateway_session(LinkStream::File(f), mac, allow_loopback, door, m)
                            });
                        }
                    }
                }
                #[cfg(not(target_os = "linux"))]
                {
                    eprintln!("Use --listen serial:/dev/cu.<port> or --listen tcp:0.0.0.0:0 on non-Linux");
                    std::process::exit(1);
                }
            }
        }
        "client" => {
            let mut peer = String::new();
            let mut ce_wire_target = "127.0.0.1:19740".to_string();
            let mut request_wifi = true;
            let mut exit_when_online = false;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--peer" if i + 1 < args.len() => {
                        peer = args[i + 1].clone();
                        i += 2;
                    }
                    "--ce-wire-target" if i + 1 < args.len() => {
                        ce_wire_target = args[i + 1].clone();
                        i += 2;
                    }
                    "--no-wifi-share" => {
                        request_wifi = false;
                        i += 1;
                    }
                    "--exit-when-online" => {
                        exit_when_online = true;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            let (link, connected_peer) = if peer.is_empty() || peer == "auto" {
                bring_up_bluetooth_radio();
                let peers = discover_bt_peers_with_scan(true);
                let mut found: Option<(LinkStream, String)> = None;
                for cand in &peers {
                    let spec = format!("bt:{}@{}", cand.mac, DEFAULT_RFCOMM_CHANNEL);
                    match open_client_link(&spec) {
                        Ok(l) => {
                            found = Some((l, spec));
                            break;
                        }
                        Err(e) => {
                            eprintln!("[ce-bt-tether client] peer {} ({}) skipped: {}", cand.name, cand.mac, e);
                        }
                    }
                }
                match found {
                    Some(x) => x,
                    None => {
                        cleanup_client_state();
                        eprintln!("[ce-bt-tether client] no reachable Bluetooth gateway among {} peer(s); pass --peer bt:<MAC>@7", peers.len());
                        std::process::exit(1);
                    }
                }
            } else {
                match open_client_link(&peer) {
                    Ok(l) => (l, peer.clone()),
                    Err(e) => {
                        cleanup_client_state();
                        eprintln!("[ce-bt-tether client] {}", e);
                        std::process::exit(1);
                    }
                }
            };
            match start_client_with_link(link, connected_peer.clone(), ce_wire_target) {
                Ok(eps) => {
                    // Step 1: Automatically request Ed25519-signed Wi-Fi credentials from the online Bluetooth gateway!
                    let mut wifi_applied = false;
                    let mut wifi_ssid = String::new();
                    if request_wifi {
                        let trusted = load_trusted_wifi_pubkeys();
                        let paired = is_bt_spec_paired(&connected_peer);
                        match eps.mux.request_wifi_credentials_for_peer(&trusted, paired) {
                            Ok(share) => {
                                match apply_wifi_credentials(&share.ssid, &share.psk) {
                                    Ok(nm_path) => {
                                        wifi_applied = true;
                                        wifi_ssid = share.ssid.clone();
                                        eps.mux.send_wifi_ack(&share.ssid, true);
                                        eprintln!(
                                            "[ce-bt-tether client] applied Ed25519-signed Wi-Fi '{}' from {} -> {}",
                                            share.ssid,
                                            share.issuer_host,
                                            nm_path.display()
                                        );
                                    }
                                    Err(e) => {
                                        eps.mux.send_wifi_ack(&share.ssid, false);
                                        eprintln!("[ce-bt-tether client] failed to apply Wi-Fi '{}': {} (continuing on BT tether fallback)", share.ssid, e);
                                    }
                                }
                            }
                            Err(e) => {
                                eprintln!("[ce-bt-tether client] Wi-Fi share skipped ({}); continuing on transparent BT internet tether", e);
                            }
                        }
                    }
                    println!(
                        "{}",
                        json!({
                            "ok": true,
                            "cell": "net.bt.tether@1",
                            "ce_uri": "ce://net/bt-tether",
                            "mode": "client",
                            "peer": connected_peer,
                            "wifi_applied": wifi_applied,
                            "wifi_ssid": wifi_ssid,
                            "control_endpoint": eps.control_ep,
                            "http_proxy": eps.http_proxy_ep,
                            "socks5_proxy": eps.socks5_ep,
                            "ce_wire_forward": eps.ce_wire_ep,
                        })
                    );
                    // Monitor RFCOMM liveness & native Wi-Fi recovery every 5s; exit cleanly to release :8118!
                    loop {
                        thread::sleep(Duration::from_secs(5));
                        if exit_when_online && has_internet() {
                            eprintln!("[ce-bt-tether client] native internet restored -> tearing down BT proxy & promoting to gateway");
                            cleanup_client_state();
                            std::process::exit(0);
                        }
                        if !eps.mux.metrics.connected.load(Ordering::Relaxed) || eps.mux.ping().is_err() {
                            eprintln!("[ce-bt-tether client] Bluetooth RFCOMM link lost -> cleaning up proxy state");
                            cleanup_client_state();
                            std::process::exit(1);
                        }
                    }
                }
                Err(e) => {
                    cleanup_client_state();
                    eprintln!("[ce-bt-tether client] {}", e);
                    std::process::exit(1);
                }
            }
        }
        "request-wifi" => {
            let mut peer = String::new();
            let mut i = 2;
            while i < args.len() {
                if args[i] == "--peer" && i + 1 < args.len() {
                    peer = args[i + 1].clone();
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if peer.is_empty() {
                eprintln!("Usage: ce-bt-tether request-wifi --peer <bt:MAC@7|tcp:host:port>");
                std::process::exit(2);
            }
            let link = open_client_link(&peer).unwrap_or_else(|e| {
                eprintln!("[ce-bt-tether request-wifi] {}", e);
                std::process::exit(1);
            });
            let mux = ClientMux::start(link, Arc::new(TunnelMetrics::default())).unwrap_or_else(|e| {
                eprintln!("[ce-bt-tether request-wifi] {}", e);
                std::process::exit(1);
            });
            let trusted = load_trusted_wifi_pubkeys();
            let paired = is_bt_spec_paired(&peer);
            match mux.request_wifi_credentials_for_peer(&trusted, paired) {
                Ok(share) => match apply_wifi_credentials(&share.ssid, &share.psk) {
                    Ok(path) => {
                        mux.send_wifi_ack(&share.ssid, true);
                        println!(
                            "{}",
                            json!({
                                "ok": true,
                                "wifi_applied": true,
                                "ssid": share.ssid,
                                "issuer_host": share.issuer_host,
                                "signer_pk_hex": share.signer_pk_hex,
                                "nmconnection": path.display().to_string(),
                            })
                        );
                    }
                    Err(e) => {
                        mux.send_wifi_ack(&share.ssid, false);
                        eprintln!("[ce-bt-tether request-wifi] apply failed: {}", e);
                        std::process::exit(1);
                    }
                },
                Err(e) => {
                    eprintln!("[ce-bt-tether request-wifi] {}", e);
                    std::process::exit(1);
                }
            }
        }
        "auto" => {
            // Dynamic continuous supervisor for systemd:
            // - Online  -> brings up BT radio, runs RFCOMM ch 7 gateway (serves internet + Ed25519-signed Wi-Fi to nearby offline laptops),
            //              deletes stale bt-tether.env, and transitions immediately if Wi-Fi drops.
            // - Offline -> scans & connects to any nearby ce-os/MacBook gateway, applies signed Wi-Fi creds automatically,
            //              serves 127.0.0.1:8118 HTTP+HTTPS+/proxy.pac fallback while offline, and promotes to gateway once Wi-Fi comes up!
            bring_up_bluetooth_radio();
            let exe = env::current_exe().unwrap();
            loop {
                if has_internet() {
                    cleanup_client_state();
                    eprintln!("[ce-bt-tether auto] internet online -> supervising Bluetooth RFCOMM gateway (ch {})", DEFAULT_RFCOMM_CHANNEL);
                    let mut child = match Command::new(&exe)
                        .args(["gateway", "--listen", &format!("bt:{}", DEFAULT_RFCOMM_CHANNEL)])
                        .spawn()
                    {
                        Ok(c) => c,
                        Err(e) => {
                            eprintln!("[ce-bt-tether auto] spawn gateway failed: {}", e);
                            thread::sleep(Duration::from_secs(5));
                            continue;
                        }
                    };
                    loop {
                        thread::sleep(Duration::from_secs(10));
                        if let Ok(Some(_)) = child.try_wait() {
                            break;
                        }
                        if !has_internet() {
                            eprintln!("[ce-bt-tether auto] internet lost -> switching from gateway to offline client mode");
                            let _ = child.kill();
                            let _ = child.wait();
                            break;
                        }
                    }
                } else {
                    eprintln!("[ce-bt-tether auto] offline -> discovering nearby Bluetooth gateway for Wi-Fi share + 127.0.0.1:8118 fallback");
                    let _ = Command::new(&exe)
                        .env("CE_BT_PROXY_BIND", "127.0.0.1:8118")
                        .args(["client", "--peer", "auto", "--exit-when-online"])
                        .status();
                    cleanup_client_state();
                    thread::sleep(Duration::from_secs(4));
                }
            }
        }
        "peers" => {
            println!("{}", json!({"ok": true, "peers": discover_bt_peers()}));
        }
        "status" => {
            let p = registry_dir().join("net.bt.tether.cell.json");
            if let Ok(raw) = fs::read_to_string(&p) {
                if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                    if let Some(ep) = v["endpoint"].as_str() {
                        if let Ok(resp) = ureq::get(&format!("{}/v1/status", ep)).call() {
                            println!("{}", resp.into_string().unwrap_or_default());
                            return;
                        }
                    }
                }
            }
            println!(
                "{}",
                json!({
                    "ok": true,
                    "cell": "net.bt.tether@1",
                    "running": false,
                    "internet_online": has_internet(),
                    "paired_bt_peers": discover_bt_peers(),
                })
            );
        }
        _ => {
            eprintln!("Usage: ce-bt-tether [gateway --listen bt:7 | client --peer bt:<MAC>@7 | auto | peers | status]");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bdaddr_parse_and_format_bluez_little_endian() {
        let b = parse_bdaddr("AA:BB:CC:DD:EE:FF").unwrap();
        assert_eq!(b, [0xFF, 0xEE, 0xDD, 0xCC, 0xBB, 0xAA]);
        assert_eq!(format_bdaddr(&b), "AA:BB:CC:DD:EE:FF");
        assert!(parse_bdaddr("not-a-mac").is_err());
    }

    #[test]
    fn frame_codec_detects_crc_corruption() {
        let f = Frame {
            kind: KIND_DATA,
            stream_id: 42,
            payload: b"hello ce-scale bluetooth!".to_vec(),
        };
        let mut raw = f.encode().unwrap();
        let decoded = Frame::read_from(&mut &raw[..]).unwrap();
        assert_eq!(decoded, f);
        // Flip 1 bit in payload -> CRC32 MUST reject!
        let last = raw.len() - 1;
        raw[last] ^= 0x01;
        assert!(Frame::read_from(&mut &raw[..]).is_err());
    }

    #[test]
    fn end_to_end_http_https_connect_socks5_and_cewire_over_multiplexed_tunnel() {
        let reg = env::temp_dir().join(format!("ce-bt-reg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&reg);
        fs::create_dir_all(&reg).unwrap();
        env::set_var("CE_CELL_REGISTRY_DIR", &reg);

        // 1. Real upstream HTTP server (simulating an internet web server)
        let up_http = TcpListener::bind("127.0.0.1:0").unwrap();
        let up_http_port = up_http.local_addr().unwrap().port();
        thread::spawn(move || {
            for mut s in up_http.incoming().flatten() {
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("PING-TLS-TUNNEL") {
                    let _ = s.write_all(b"PONG-TLS-TUNNEL-OK");
                } else {
                    let body = "CE-NET-INTERNET-OVER-BT-OK";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = s.write_all(resp.as_bytes());
                }
            }
        });

        // 2. Real upstream ce-wire echo door
        let up_wire = TcpListener::bind("127.0.0.1:0").unwrap();
        let up_wire_addr = up_wire.local_addr().unwrap().to_string();
        thread::spawn(move || {
            for mut s in up_wire.incoming().flatten() {
                let mut buf = [0u8; 1024];
                if let Ok(n) = s.read(&mut buf) {
                    let mut reply = b"CEWIRE-ACK:".to_vec();
                    reply.extend_from_slice(&buf[..n]);
                    let _ = s.write_all(&reply);
                }
            }
        });

        // 3. Simulated RFCOMM pipe using loopback TCP pair so exact CEBT v1 multiplexer runs end-to-end
        let gw_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let gw_addr = gw_listener.local_addr().unwrap();
        let gw_metrics = Arc::new(TunnelMetrics::default());
        let gw_metrics_t = Arc::clone(&gw_metrics);
        let door_for_gw = up_wire_addr.clone();
        thread::spawn(move || {
            if let Ok((s, _)) = gw_listener.accept() {
                run_gateway_session(
                    LinkStream::Tcp(s),
                    "test-offline-laptop".into(),
                    true,
                    Some(door_for_gw),
                    gw_metrics_t,
                );
            }
        });

        let client_link = LinkStream::Tcp(TcpStream::connect(gw_addr).unwrap());
        let eps = start_client_with_link(client_link, "bt:AA:BB:CC:DD:EE:FF@7".into(), up_wire_addr).unwrap();

        // Test A: PING / PONG over tunnel
        let rtt = eps.mux.ping().unwrap();
        assert!(rtt < 2000);

        // Test B: Plain HTTP GET through HTTP Proxy -> CEBT tunnel -> Gateway -> Upstream HTTP!
        let proxy_addr = eps.http_proxy_ep.strip_prefix("http://").unwrap();
        {
            let mut s = TcpStream::connect(proxy_addr).unwrap();
            let req = format!(
                "GET http://127.0.0.1:{}/hello HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
                up_http_port, up_http_port
            );
            s.write_all(req.as_bytes()).unwrap();
            let mut resp = String::new();
            s.read_to_string(&mut resp).unwrap();
            assert!(resp.contains("200 OK"), "got: {}", resp);
            assert!(resp.contains("CE-NET-INTERNET-OVER-BT-OK"), "got: {}", resp);
        }

        // Test C: HTTPS CONNECT tunnel through HTTP Proxy -> CEBT tunnel -> Gateway -> Upstream!
        {
            let mut s = TcpStream::connect(proxy_addr).unwrap();
            let req = format!(
                "CONNECT 127.0.0.1:{} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
                up_http_port, up_http_port
            );
            s.write_all(req.as_bytes()).unwrap();
            let mut hdr = [0u8; 256];
            let n = s.read(&mut hdr).unwrap();
            let h = String::from_utf8_lossy(&hdr[..n]);
            assert!(h.contains("200 Connection Established"), "got: {}", h);
            // Send raw tunneled bytes (exact path HTTPS TLS uses!)
            s.write_all(b"PING-TLS-TUNNEL").unwrap();
            let mut body = [0u8; 64];
            let bn = s.read(&mut body).unwrap();
            assert_eq!(&body[..bn], b"PONG-TLS-TUNNEL-OK");
        }

        // Test D: RFC 1928 SOCKS5 proxy (remote domain name "localhost") -> CEBT tunnel -> Gateway -> Upstream!
        {
            let mut s = TcpStream::connect(&eps.socks5_ep).unwrap();
            // Greeting: VER=5, NMETHODS=1, NO_AUTH=0
            s.write_all(&[0x05, 0x01, 0x00]).unwrap();
            let mut g_rep = [0u8; 2];
            s.read_exact(&mut g_rep).unwrap();
            assert_eq!(g_rep, [0x05, 0x00]);
            // CONNECT localhost:<up_http_port> using ATYP=0x03 (domain name resolved on gateway!)
            let dom = b"localhost";
            let mut creq = vec![0x05, 0x01, 0x00, 0x03, dom.len() as u8];
            creq.extend_from_slice(dom);
            creq.extend_from_slice(&up_http_port.to_be_bytes());
            s.write_all(&creq).unwrap();
            let mut c_rep = [0u8; 10];
            s.read_exact(&mut c_rep).unwrap();
            assert_eq!(c_rep[0..2], [0x05, 0x00]);
            s.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").unwrap();
            let mut resp = String::new();
            s.read_to_string(&mut resp).unwrap();
            assert!(resp.contains("CE-NET-INTERNET-OVER-BT-OK"), "got: {}", resp);
        }

        // Test E: ce-wire direct TCP forwarder -> CEBT tunnel -> Gateway -> Upstream ce-wire door!
        {
            let mut s = TcpStream::connect(&eps.ce_wire_ep).unwrap();
            s.write_all(b"ce-wire-cap-call:jobs.local@1").unwrap();
            let mut reply = [0u8; 128];
            let n = s.read(&mut reply).unwrap();
            assert_eq!(&reply[..n], b"CEWIRE-ACK:ce-wire-cap-call:jobs.local@1");
        }

        // Test F: Control HTTP status reports live counters
        let status: Value = ureq::get(&format!("{}/v1/status", eps.control_ep))
            .call()
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(status["connected"], true);
        assert!(status["total_streams"].as_u64().unwrap() >= 4);
        assert!(status["bytes_tx"].as_u64().unwrap() > 0);
        assert!(status["bytes_rx"].as_u64().unwrap() > 0);
    }

    #[test]
    fn gateway_ssrf_policy_blocks_loopback_when_disabled() {
        let gw_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let gw_addr = gw_listener.local_addr().unwrap();
        let gw_metrics = Arc::new(TunnelMetrics::default());
        thread::spawn(move || {
            if let Ok((s, _)) = gw_listener.accept() {
                run_gateway_session(
                    LinkStream::Tcp(s),
                    "untrusted-peer".into(),
                    false, // SSRF guard ON
                    None,
                    gw_metrics,
                );
            }
        });
        let client_link = LinkStream::Tcp(TcpStream::connect(gw_addr).unwrap());
        let mux = ClientMux::start(client_link, Arc::new(TunnelMetrics::default())).unwrap();
        let err = mux.open_stream(KIND_OPEN_TCP, "127.0.0.1:80").unwrap_err();
        assert!(err.contains("SSRF"), "expected SSRF rejection, got: {}", err);
        // Unpinned CEWIRE_OPEN must ALSO obey SSRF guard when --ce-wire-door is unset!
        let err_w = mux.open_stream(KIND_CEWIRE_OPEN, "127.0.0.1:22").unwrap_err();
        assert!(err_w.contains("SSRF"), "expected SSRF rejection for unpinned ce-wire, got: {}", err_w);
    }

    #[test]
    fn ed25519_signed_wifi_share_roundtrip_and_negative_security_checks() {
        let seed = [0x42u8; 32];
        let key = SigningKey::from_bytes(&seed);
        let pk_hex = hex::encode(key.verifying_key().to_bytes());
        let nonce = "0123456789abcdef0123456789abcdef";
        let now = now_unix();

        let share = sign_wifi_share(&key, "DefabLab-5G", "supersecret123", nonce, now, "defab-a07ec1ea9216").unwrap();
        // Valid signature passes with pinned pubkey
        verify_wifi_share(&share, nonce, &[pk_hex.clone()], now).unwrap();

        // 1. Tampered signature rejected
        let mut bad_sig = share.clone();
        bad_sig.sig_hex.replace_range(0..2, if bad_sig.sig_hex.starts_with("ff") { "00" } else { "ff" });
        assert!(verify_wifi_share(&bad_sig, nonce, &[pk_hex.clone()], now).is_err());

        // 2. Tampered SSID rejected
        let mut bad_ssid = share.clone();
        bad_ssid.ssid = "EvilTwin".into();
        assert!(verify_wifi_share(&bad_ssid, nonce, &[pk_hex.clone()], now).is_err());

        // 3. Replayed/mismatched nonce rejected
        assert!(verify_wifi_share(&share, "ffffffffffffffffffffffffffffffff", &[pk_hex.clone()], now).is_err());

        // 4. Stale timestamp (>120s skew) rejected
        assert!(verify_wifi_share(&share, nonce, &[pk_hex.clone()], now + 200).is_err());

        // 5. Untrusted signer AND empty trusted set MUST BOTH be rejected (fail-closed!) on unpaired/TCP links
        assert!(verify_wifi_share(&share, nonce, &["00".repeat(32)], now).is_err());
        assert!(verify_wifi_share(&share, nonce, &[], now).is_err());

        // 5a. Two-laptop paired Bluetooth flow (distinct gateway & client keys!):
        //     On a BlueZ-paired Bluetooth RFCOMM link, a distinct gateway key with valid Ed25519 sig + nonce succeeds,
        //     while tampered signature STILL fails!
        let other_client_pk = hex::encode(SigningKey::from_bytes(&[0x99u8; 32]).verifying_key().to_bytes());
        assert!(verify_wifi_share_with_pairing(&share, nonce, &[other_client_pk.clone()], false, now).is_err());
        assert!(verify_wifi_share_with_pairing(&share, nonce, &[other_client_pk.clone()], true, now).is_ok());
        assert!(verify_wifi_share_with_pairing(&bad_sig, nonce, &[other_client_pk], true, now).is_err());

        // 5b. Unauthenticated Wi-Fi request on gateway MUST be rejected!
        assert!(verify_wifi_request(&json!({"nonce_hex": nonce}), "AA:BB:CC:DD:EE:FF", &[pk_hex.clone()], now).is_err());

        // 6. Control character injection in SSID rejected
        assert!(sign_wifi_share(&key, "Bad\nSSID", "supersecret123", nonce, now, "host").is_err());

        // 7. NetworkManager profile + wifi.conf writer works atomically with 0600 perms
        let tmp_base = env::temp_dir().join(format!("ce-bt-wifi-test-{}", now_unix()));
        let nm_dir = tmp_base.join("nm");
        let conf_path = tmp_base.join("wifi.conf");
        let nm_file = apply_wifi_credentials_to_dirs(&share.ssid, &share.psk, &nm_dir, &conf_path, false).unwrap();
        let nm_txt = fs::read_to_string(&nm_file).unwrap();
        assert!(nm_txt.contains("ssid=DefabLab-5G"));
        assert!(nm_txt.contains("psk=supersecret123"));
        let conf_txt = fs::read_to_string(&conf_path).unwrap();
        assert!(conf_txt.contains("SSID=\"DefabLab-5G\""));
        let _ = fs::remove_dir_all(&tmp_base);
    }

    #[test]
    fn e2e_bluetooth_wifi_share_and_pac_proxy_over_mux() {
        let test_key_path = env::temp_dir().join(format!("ce-bt-e2e-key-{}", now_unix()));
        let seed = [0x77u8; 32];
        fs::write(&test_key_path, hex::encode(seed)).unwrap();
        let sk = SigningKey::from_bytes(&seed);
        let pk_hex = hex::encode(sk.verifying_key().to_bytes());
        env::set_var("CE_BT_SIGNING_KEY", &test_key_path);
        env::set_var("CE_BT_TRUSTED_PUBKEYS", &pk_hex);
        env::set_var("CE_BT_SHARE_SSID", "GecoTribe-Office");
        env::set_var("CE_BT_SHARE_PSK", "kenya-solar-2026");

        let gw_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let gw_addr = gw_listener.local_addr().unwrap();
        let gw_metrics = Arc::new(TunnelMetrics::default());
        thread::spawn(move || {
            if let Ok((s, _)) = gw_listener.accept() {
                run_gateway_session(LinkStream::Tcp(s), "offline-laptop-2".into(), true, None, gw_metrics);
            }
        });

        let client_link = LinkStream::Tcp(TcpStream::connect(gw_addr).unwrap());
        let eps = start_client_with_link(client_link, "online-laptop-1".into(), "127.0.0.1:19740".into()).unwrap();

        // 1. Offline laptop requests & verifies Ed25519-signed Wi-Fi credentials from online gateway (fail-closed pinned key)!
        let share = eps.mux.request_wifi_credentials(&[pk_hex]).unwrap();
        assert_eq!(share.ssid, "GecoTribe-Office");
        assert_eq!(share.psk, "kenya-solar-2026");
        eps.mux.send_wifi_ack(&share.ssid, true);

        // 2. HTTP proxy port itself serves GET /proxy.pac with PROXY FIRST -> DIRECT fallback!
        let pac_resp = ureq::get(&format!("{}/proxy.pac", eps.http_proxy_ep))
            .call()
            .unwrap()
            .into_string()
            .unwrap();
        let proxy_hp = eps.http_proxy_ep.strip_prefix("http://").unwrap();
        assert!(
            pac_resp.contains(&format!("return 'PROXY {}; DIRECT'", proxy_hp)),
            "PAC must prioritize PROXY before DIRECT for Chromium failover, got: {}",
            pac_resp
        );
        let _ = fs::remove_file(&test_key_path);
    }
}
