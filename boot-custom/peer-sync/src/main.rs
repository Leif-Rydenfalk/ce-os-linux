//! `ce-peer-sync` — Open-Source LAN-First Content-Addressed Artifact & Capability Sync Cell (`ce://sync/peer`).
//!
//! Install ONCE on one device, then sync models (e.g. 23.4 GB Qwen4-35B-A3B), `.cell/` capabilities,
//! AI skills, and runtimes across 2..100+ sibling laptops over local LAN with SHA-256 verification
//! and ZERO duplicate internet downloads.
//!
//! Zero hardcoded ports: binds `0.0.0.0:0` and announces `net.peer.sync` (`ce://sync/peer`)
//! into `/run/ce-os/cell-registry/net.peer.sync.cell.json`.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactEntry {
    pub id: String,
    pub kind: String, // "model" | "cell" | "skill" | "runtime"
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub rel_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub abs_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogResponse {
    pub schema: String,
    pub ce_uri: String,
    pub hostname: String,
    pub ip: String,
    pub endpoint: String,
    pub count: usize,
    pub total_bytes: u64,
    pub artifacts: Vec<ArtifactEntry>,
    pub ts_unix: u64,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn hostname() -> String {
    fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "ce-node".to_string())
}

fn local_lan_ip() -> String {
    if let Ok(out) = Command::new("hostname").arg("-I").output() {
        if out.status.success() {
            if let Some(first) = String::from_utf8_lossy(&out.stdout).split_whitespace().next() {
                if !first.is_empty() && first != "127.0.0.1" {
                    return first.to_string();
                }
            }
        }
    }
    "127.0.0.1".to_string()
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 2 * 1024 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn cached_sha256(path: &Path, cache: &Mutex<HashMap<String, (u64, u64, String)>>) -> Option<String> {
    // Fast path 1: sibling `.verified` file containing pinned SHA-256 (used by Qwen4 downloader)
    let verified = PathBuf::from(format!("{}.verified", path.display()));
    if let Ok(raw) = fs::read_to_string(&verified) {
        let h = raw.trim().to_ascii_lowercase();
        if h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(h);
        }
    }
    let meta = fs::metadata(path).ok()?;
    let size = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let key = path.display().to_string();
    if let Ok(g) = cache.lock() {
        if let Some((cs, cm, ch)) = g.get(&key) {
            if *cs == size && *cm == mtime {
                return Some(ch.clone());
            }
        }
    }
    // Avoid hashing multi-GB unverified `.part` files on request path
    if size > 512 * 1024 * 1024 {
        return None;
    }
    let digest = sha256_file(path).ok()?;
    if let Ok(mut g) = cache.lock() {
        g.insert(key, (size, mtime, digest.clone()));
    }
    Some(digest)
}

fn scan_artifacts(cache: &Mutex<HashMap<String, (u64, u64, String)>>) -> Vec<ArtifactEntry> {
    let mut out = Vec::new();

    // 1. Verified local LLM models under /var/lib/ce-os/models/
    let models_root = Path::new("/var/lib/ce-os/models");
    if let Ok(dirs) = fs::read_dir(models_root) {
        for dir in dirs.flatten() {
            if !dir.path().is_dir() {
                continue;
            }
            let model_dir = dir.file_name().to_string_lossy().to_string();
            if let Ok(files) = fs::read_dir(dir.path()) {
                for ent in files.flatten() {
                    let p = ent.path();
                    let name = ent.file_name().to_string_lossy().to_string();
                    if !p.is_file() || !name.ends_with(".gguf") {
                        continue;
                    }
                    let size = ent.metadata().map(|m| m.len()).unwrap_or(0);
                    if let Some(sha) = cached_sha256(&p, cache) {
                        out.push(ArtifactEntry {
                            id: format!("model/{model_dir}/{name}"),
                            kind: "model".into(),
                            name: name.clone(),
                            size,
                            sha256: sha,
                            rel_path: format!("models/{model_dir}/{name}"),
                            abs_path: Some(p.display().to_string()),
                        });
                    }
                }
            }
        }
    }

    // 2. Installed .cell/ run entrypoints under /opt/ce-os/cells/
    let cells_root = Path::new("/opt/ce-os/cells");
    if let Ok(dirs) = fs::read_dir(cells_root) {
        for dir in dirs.flatten() {
            if !dir.path().is_dir() {
                continue;
            }
            let cap = dir.file_name().to_string_lossy().to_string();
            let run_p = dir.path().join("run");
            if run_p.is_file() {
                let size = fs::metadata(&run_p).map(|m| m.len()).unwrap_or(0);
                if let Some(sha) = cached_sha256(&run_p, cache) {
                    out.push(ArtifactEntry {
                        id: format!("cell/{cap}/run"),
                        kind: "cell".into(),
                        name: cap.clone(),
                        size,
                        sha256: sha,
                        rel_path: format!("cells/{cap}/run"),
                        abs_path: Some(run_p.display().to_string()),
                    });
                }
            }
        }
    }

    // 3. Canonical AI skills under /etc/skel/.agents/skills/
    let skills_root = Path::new("/etc/skel/.agents/skills");
    if let Ok(dirs) = fs::read_dir(skills_root) {
        for dir in dirs.flatten() {
            let skill_name = dir.file_name().to_string_lossy().to_string();
            let md = dir.path().join("SKILL.md");
            if md.is_file() {
                let size = fs::metadata(&md).map(|m| m.len()).unwrap_or(0);
                if let Some(sha) = cached_sha256(&md, cache) {
                    out.push(ArtifactEntry {
                        id: format!("skill/{skill_name}"),
                        kind: "skill".into(),
                        name: skill_name,
                        size,
                        sha256: sha,
                        rel_path: "SKILL.md".into(),
                        abs_path: Some(md.display().to_string()),
                    });
                }
            }
        }
    }

    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn write_json_resp(stream: &mut TcpStream, code: u16, reason: &str, body: &[u8]) {
    let hdr = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(hdr.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn parse_range(hdr: &str, total: u64) -> Option<(u64, u64)> {
    let spec = hdr.trim().strip_prefix("bytes=")?;
    let (a, b) = spec.split_once('-')?;
    let start: u64 = a.trim().parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if b.trim().is_empty() {
        total - 1
    } else {
        b.trim().parse::<u64>().ok()?.min(total - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

struct ServerState {
    host: String,
    ip: String,
    endpoint: String,
    sha_cache: Mutex<HashMap<String, (u64, u64, String)>>,
}

fn handle_client(mut stream: TcpStream, state: Arc<ServerState>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let (method, raw_path) = (parts[0], parts[1]);
    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let t = line.trim_end_matches(&['\r', '\n'][..]);
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    if method != "GET" && method != "HEAD" {
        write_json_resp(&mut stream, 405, "Method Not Allowed", br#"{"error":"read-only peer sync"}"#);
        return;
    }

    if raw_path == "/health" {
        let body = serde_json::json!({
            "ok": true,
            "cap": "net.peer.sync",
            "ce_uri": "ce://sync/peer",
            "hostname": state.host,
            "endpoint": state.endpoint,
        });
        write_json_resp(&mut stream, 200, "OK", body.to_string().as_bytes());
        return;
    }

    if raw_path == "/v1/catalog" {
        let mut arts = scan_artifacts(&state.sha_cache);
        let total_bytes: u64 = arts.iter().map(|a| a.size).sum();
        for a in &mut arts {
            a.abs_path = None; // never leak host filesystem paths
        }
        let resp = CatalogResponse {
            schema: "ce-peer-sync/v1".into(),
            ce_uri: "ce://sync/peer".into(),
            hostname: state.host.clone(),
            ip: state.ip.clone(),
            endpoint: state.endpoint.clone(),
            count: arts.len(),
            total_bytes,
            artifacts: arts,
            ts_unix: now_unix(),
        };
        let bytes = serde_json::to_vec_pretty(&resp).unwrap_or_else(|_| b"{}".to_vec());
        write_json_resp(&mut stream, 200, "OK", &bytes);
        return;
    }

    if let Some(id) = raw_path.strip_prefix("/v1/blob/") {
        let arts = scan_artifacts(&state.sha_cache);
        let Some(item) = arts.into_iter().find(|a| a.id == id) else {
            write_json_resp(&mut stream, 404, "Not Found", br#"{"error":"artifact not found"}"#);
            return;
        };
        let Some(abs_path) = item.abs_path else {
            write_json_resp(&mut stream, 500, "Internal Server Error", br#"{"error":"missing path"}"#);
            return;
        };
        let mut f = match File::open(&abs_path) {
            Ok(f) => f,
            Err(_) => {
                write_json_resp(&mut stream, 404, "Not Found", br#"{"error":"file unreadable"}"#);
                return;
            }
        };
        let total = item.size;
        let (status, reason, start, end) = if let Some(rh) = headers.get("range") {
            match parse_range(rh, total) {
                Some((s, e)) => (206, "Partial Content", s, e),
                None => {
                    write_json_resp(&mut stream, 416, "Range Not Satisfiable", br#"{"error":"bad range"}"#);
                    return;
                }
            }
        } else {
            (200, "OK", 0, total.saturating_sub(1))
        };
        let len = if total == 0 { 0 } else { end - start + 1 };
        let mut hdr = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nX-CE-SHA256: {}\r\nContent-Length: {len}\r\nConnection: close\r\n",
            item.sha256
        );
        if status == 206 {
            hdr.push_str(&format!("Content-Range: bytes {start}-{end}/{total}\r\n"));
        }
        hdr.push_str("\r\n");
        if stream.write_all(hdr.as_bytes()).is_err() {
            return;
        }
        if method == "HEAD" || len == 0 {
            let _ = stream.flush();
            return;
        }
        if f.seek(SeekFrom::Start(start)).is_err() {
            return;
        }
        let mut remaining = len;
        let mut buf = vec![0u8; 1024 * 1024];
        while remaining > 0 {
            let want = (remaining as usize).min(buf.len());
            match f.read(&mut buf[..want]) {
                Ok(0) => break,
                Ok(n) => {
                    if stream.write_all(&buf[..n]).is_err() {
                        return;
                    }
                    remaining -= n as u64;
                }
                Err(_) => return,
            }
        }
        let _ = stream.flush();
        return;
    }

    write_json_resp(&mut stream, 404, "Not Found", br#"{"error":"unknown route"}"#);
}

fn announce(registry_dir: &Path, endpoint: &str, host: &str) {
    let _ = fs::create_dir_all(registry_dir);
    let advert = serde_json::json!({
        "schema": "ce-cell-registry/v1",
        "cap": "net.peer.sync",
        "capability": "net.peer.sync",
        "ce_uri": "ce://sync/peer",
        "cell_uri": "ce://sync/peer",
        "endpoint": endpoint,
        "hostname": host,
        "status": "live",
        "github_url": "https://github.com/Leif-Rydenfalk/ce-os-linux/tree/main/boot-custom/peer-sync",
        "ts_unix": now_unix()
    });
    let tmp = registry_dir.join("net.peer.sync.cell.json.tmp");
    let dst = registry_dir.join("net.peer.sync.cell.json");
    if fs::write(&tmp, serde_json::to_string_pretty(&advert).unwrap() + "\n").is_ok() {
        let _ = fs::rename(&tmp, &dst);
    }
}

fn discover_peer_endpoints() -> Vec<String> {
    let mut eps = Vec::new();
    // 1. Local cell registry
    if let Ok(raw) = fs::read_to_string("/run/ce-os/cell-registry/net.peer.sync.cell.json") {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(ep) = v["endpoint"].as_str() {
                eps.push(ep.trim_end_matches('/').to_string());
            }
        }
    }
    // 2. Sibling org laptops via /run/ce-os/cluster-peers.json -> query their ce-cap-exec /v1/caps!
    if let Ok(raw) = fs::read_to_string("/run/ce-os/cluster-peers.json") {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(peers) = v["peers"].as_array() {
                for p in peers {
                    if p["self"].as_bool() == Some(true) {
                        continue;
                    }
                    let Some(ip) = p["ip"].as_str() else { continue };
                    let port = p["port"].as_u64().unwrap_or(0);
                    if port == 0 {
                        continue;
                    }
                    if let Ok(out) = Command::new("curl")
                        .args(["--noproxy", "*", "-fsS", "--max-time", "2", &format!("http://{ip}:{port}/v1/caps")])
                        .output()
                    {
                        if out.status.success() {
                            if let Ok(cv) = serde_json::from_slice::<serde_json::Value>(&out.stdout) {
                                if let Some(caps) = cv["caps"].as_array() {
                                    for c in caps {
                                        if c["cap"].as_str() == Some("net.peer.sync")
                                            || c["ce_uri"].as_str() == Some("ce://sync/peer")
                                        {
                                            if let Some(ep) = c["endpoint"].as_str() {
                                                let s = ep.trim_end_matches('/').to_string();
                                                if !eps.contains(&s) {
                                                    eps.push(s);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    eps
}

fn fetch_catalog(ep: &str) -> Option<CatalogResponse> {
    let out = Command::new("curl")
        .args(["--noproxy", "*", "-fsS", "--max-time", "4", &format!("{ep}/v1/catalog")])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

fn cmd_discover() {
    let eps = discover_peer_endpoints();
    let mut catalogs = Vec::new();
    for ep in eps {
        if let Some(cat) = fetch_catalog(&ep) {
            catalogs.push(cat);
        }
    }
    println!("{}", serde_json::to_string_pretty(&catalogs).unwrap());
}

fn cmd_pull(id: &str, dest: &Path) -> Result<(), String> {
    let eps = discover_peer_endpoints();
    let mut found: Option<(String, ArtifactEntry)> = None;
    for ep in &eps {
        if let Some(cat) = fetch_catalog(ep) {
            if let Some(a) = cat.artifacts.into_iter().find(|x| x.id == id || x.name == id) {
                found = Some((ep.clone(), a));
                break;
            }
        }
    }
    let Some((ep, art)) = found else {
        return Err(format!("artifact '{id}' not found on any LAN peer ({} checked)", eps.len()));
    };
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let part = PathBuf::from(format!("{}.part", dest.display()));
    let url = format!("{ep}/v1/blob/{}", art.id);
    eprintln!("[ce-peer-sync] pulling {} ({} bytes) over LAN from {url}", art.id, art.size);
    let status = Command::new("curl")
        .args(["--noproxy", "*", "-fL", "-C", "-", "--retry", "3", "-o", &part.display().to_string(), &url])
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("LAN transfer failed (exit {:?})", status.code()));
    }
    let actual = sha256_file(&part)?;
    if actual != art.sha256 {
        let _ = fs::remove_file(&part);
        return Err(format!("SHA-256 mismatch: got {actual}, expected {}", art.sha256));
    }
    fs::rename(&part, dest).map_err(|e| e.to_string())?;
    let verified_flag = PathBuf::from(format!("{}.verified", dest.display()));
    let _ = fs::write(&verified_flag, format!("{actual}\n"));
    println!("{}", serde_json::json!({
        "ok": true,
        "id": art.id,
        "source": ep,
        "dest": dest.display().to_string(),
        "size": art.size,
        "sha256": actual,
        "lan_sync": true
    }));
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("serve") => {
            let mut bind = "0.0.0.0:0".to_string();
            let mut registry_dir = PathBuf::from("/run/ce-os/cell-registry");
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--bind" if i + 1 < args.len() => { bind = args[i + 1].clone(); i += 2; }
                    "--registry-dir" if i + 1 < args.len() => { registry_dir = PathBuf::from(&args[i + 1]); i += 2; }
                    _ => i += 1,
                }
            }
            let listener = TcpListener::bind(&bind).expect("bind failed");
            let port = listener.local_addr().unwrap().port();
            let ip = local_lan_ip();
            let host = hostname();
            let endpoint = format!("http://{ip}:{port}");
            announce(&registry_dir, &endpoint, &host);
            let state = Arc::new(ServerState {
                host: host.clone(),
                ip,
                endpoint: endpoint.clone(),
                sha_cache: Mutex::new(HashMap::new()),
            });
            println!("{}", serde_json::json!({"ok": true, "cap": "net.peer.sync", "ce_uri": "ce://sync/peer", "endpoint": endpoint}));
            // Periodically refresh registry timestamp
            let reg_clone = registry_dir.clone();
            let ep_clone = endpoint.clone();
            let host_clone = host.clone();
            thread::spawn(move || loop {
                thread::sleep(Duration::from_secs(60));
                announce(&reg_clone, &ep_clone, &host_clone);
            });
            for conn in listener.incoming().flatten() {
                let st = Arc::clone(&state);
                thread::spawn(move || handle_client(conn, st));
            }
        }
        Some("discover") => cmd_discover(),
        Some("pull") if args.len() >= 4 && args[2] == "--dest" => {
            if let Err(e) = cmd_pull(&args[1], Path::new(&args[3])) {
                eprintln!("ce-peer-sync: {e}");
                std::process::exit(1);
            }
        }
        _ => {
            eprintln!("usage:\n  ce-peer-sync serve [--bind 0.0.0.0:0] [--registry-dir /run/ce-os/cell-registry]\n  ce-peer-sync discover\n  ce-peer-sync pull <artifact-id> --dest <path>");
            std::process::exit(1);
        }
    }
}
