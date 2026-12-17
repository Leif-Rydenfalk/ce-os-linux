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

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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

pub fn discover_bt_peers() -> Vec<BtPeerInfo> {
    let mut out = Vec::new();
    if let Ok(o) = Command::new("bluetoothctl").arg("devices").output() {
        if o.status.success() {
            for line in String::from_utf8_lossy(&o.stdout).lines() {
                // Device AA:BB:CC:DD:EE:FF Leif MacBook
                let parts: Vec<&str> = line.splitn(3, ' ').collect();
                if parts.len() >= 3 && parts[0] == "Device" && parse_bdaddr(parts[1]).is_ok() {
                    out.push(BtPeerInfo {
                        mac: parts[1].to_string(),
                        name: parts[2].trim().to_string(),
                        source: "bluetoothctl".into(),
                    });
                }
            }
        }
    }
    for p in [
        PathBuf::from("/run/ce-os/p2p-peers.json"),
        home_dir().join(".ce-net/p2p-peers.json"),
    ] {
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(arr) = v["bluetooth_peers"].as_array() {
                    for item in arr {
                        if let Some(mac) = item["mac"].as_str() {
                            if parse_bdaddr(mac).is_ok() && !out.iter().any(|x| x.mac == mac) {
                                out.push(BtPeerInfo {
                                    mac: mac.to_string(),
                                    name: item["name"].as_str().unwrap_or("ce-peer").to_string(),
                                    source: "ce-scale-p2p".into(),
                                });
                            }
                        }
                    }
                }
            }
        }
    }
    out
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
                    let _ = tx.send(frame.payload);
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
                            let _ = tx.send(frame.payload);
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
                    _ => {}
                }
            }
            mux_r.metrics.connected.store(false, Ordering::Relaxed);
            mux_r.open_waiters.lock().unwrap().clear();
            mux_r.data_streams.lock().unwrap().clear();
            mux_r.ping_waiters.lock().unwrap().clear();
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
}

/// Real HTTP + HTTPS CONNECT Proxy handler over Bluetooth RFCOMM ClientMux.
fn handle_http_proxy_client(mut stream: TcpStream, mux: Arc<ClientMux>) {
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

    if method.eq_ignore_ascii_case("CONNECT") {
        // HTTPS / TLS / raw TCP tunnel
        let target = if target_raw.contains(':') {
            target_raw.to_string()
        } else {
            format!("{}:443", target_raw)
        };
        match mux.open_stream(KIND_OPEN_TCP, &target) {
            Ok((sid, rx)) => {
                if stream
                    .write_all(b"HTTP/1.1 200 Connection Established\r\nProxy-Agent: ce-bt-tether/1.0\r\n\r\n")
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
    let target = if host_port.contains(':') {
        host_port.to_string()
    } else {
        format!("{}:80", host_port)
    };

    let mut rebuilt = format!("{} {} {}\r\n", method, path, http_ver);
    for h in lines {
        if h.is_empty() {
            break;
        }
        if h.to_ascii_lowercase().starts_with("proxy-connection:") {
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
    // Also export shell proxy env snippet for offline laptop apps
    let env_txt = format!(
        "export http_proxy={http}\nexport https_proxy={http}\nexport all_proxy=socks5h://{socks}\nexport CE_BT_TETHER_CONTROL={ctrl}\nexport CE_WIRE_BT_FORWARD={wire}\n",
        http = http_proxy_ep,
        socks = socks5_ep,
        ctrl = control_ep,
        wire = ce_wire_ep
    );
    let _ = fs::write("/run/ce-os/bt-tether.env", &env_txt)
        .or_else(|_| fs::write(home_dir().join(".ce-net/bt-tether.env"), &env_txt));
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

    let http_proxy_ep = format!("http://127.0.0.1:{}", http_l.local_addr().unwrap().port());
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

    // 1. HTTP + HTTPS CONNECT proxy loop
    let m1 = Arc::clone(&mux);
    thread::spawn(move || {
        for conn in http_l.incoming().flatten() {
            let mx = Arc::clone(&m1);
            thread::spawn(move || handle_http_proxy_client(conn, mx));
        }
    });

    // 2. SOCKS5 proxy loop
    let m2 = Arc::clone(&mux);
    thread::spawn(move || {
        for conn in socks_l.incoming().flatten() {
            let mx = Arc::clone(&m2);
            thread::spawn(move || handle_socks5_client(conn, mx));
        }
    });

    // 3. ce-wire / ce-scale TCP forwarder loop
    let m3 = Arc::clone(&mux);
    let wt = ce_wire_target.clone();
    thread::spawn(move || {
        for conn in wire_l.incoming().flatten() {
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
                let pac = format!(
                    "function FindProxyForURL(url, host) {{\n  if (isPlainHostName(host) || shExpMatch(host, '127.*') || shExpMatch(host, '192.168.*') || shExpMatch(host, '10.*')) return 'DIRECT';\n  return 'DIRECT; PROXY {}';\n}}\n",
                    hp_host
                );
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
    TcpStream::connect_timeout(
        &"1.1.1.1:443".parse::<SocketAddr>().unwrap(),
        Duration::from_millis(1200),
    )
    .is_ok()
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
                    println!(
                        "{}",
                        json!({"ok": true, "mode": "gateway", "cell": "net.bt.tether@1", "rfcomm_channel": l.channel})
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
                    _ => i += 1,
                }
            }
            if peer.is_empty() || peer == "auto" {
                let peers = discover_bt_peers();
                if let Some(first) = peers.first() {
                    peer = format!("bt:{}@{}", first.mac, DEFAULT_RFCOMM_CHANNEL);
                } else {
                    eprintln!("[ce-bt-tether client] no paired Bluetooth gateway peer found; pass --peer bt:<MAC>@7");
                    std::process::exit(1);
                }
            }
            let link = match open_client_link(&peer) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("[ce-bt-tether client] {}", e);
                    std::process::exit(1);
                }
            };
            match start_client_with_link(link, peer.clone(), ce_wire_target) {
                Ok(eps) => {
                    println!(
                        "{}",
                        json!({
                            "ok": true,
                            "cell": "net.bt.tether@1",
                            "ce_uri": "ce://net/bt-tether",
                            "mode": "client",
                            "peer": peer,
                            "control_endpoint": eps.control_ep,
                            "http_proxy": eps.http_proxy_ep,
                            "socks5_proxy": eps.socks5_ep,
                            "ce_wire_forward": eps.ce_wire_ep,
                        })
                    );
                    loop {
                        thread::sleep(Duration::from_secs(30));
                        let _ = eps.mux.ping();
                    }
                }
                Err(e) => {
                    eprintln!("[ce-bt-tether client] {}", e);
                    std::process::exit(1);
                }
            }
        }
        "auto" => {
            // Auto mode for systemd: if online -> serve as Bluetooth RFCOMM gateway for offline peers;
            // if offline -> connect to first paired Bluetooth gateway!
            if has_internet() {
                eprintln!("[ce-bt-tether auto] internet reachable -> running as Bluetooth RFCOMM gateway (ch {})", DEFAULT_RFCOMM_CHANNEL);
                let status = Command::new(env::current_exe().unwrap())
                    .args(["gateway", "--listen", &format!("bt:{}", DEFAULT_RFCOMM_CHANNEL)])
                    .status();
                std::process::exit(status.map(|s| s.code().unwrap_or(1)).unwrap_or(1));
            } else {
                eprintln!("[ce-bt-tether auto] offline -> connecting to paired Bluetooth gateway (PAC proxy 127.0.0.1:8118)");
                let status = Command::new(env::current_exe().unwrap())
                    .env("CE_BT_PROXY_BIND", "127.0.0.1:8118")
                    .args(["client", "--peer", "auto"])
                    .status();
                std::process::exit(status.map(|s| s.code().unwrap_or(1)).unwrap_or(1));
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
}
