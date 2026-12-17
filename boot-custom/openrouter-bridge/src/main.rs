//! `ce-openrouter-bridge` — Pure-Rust Local Qwen4-35B + OpenRouter Local Bridge (`.cell/` `llm.openrouter.bridge`).
//!
//! Architecture:
//!   - Serves an OpenAI-compatible `/v1/models`, `/v1/chat/completions` (both JSON & SSE streaming),
//!     and `/health` API on localhost (ephemeral or configured port), announced as `ce://llm/openrouter-bridge`.
//!   - **Local-first**: Probes `CE_LOCAL_QWEN4_URL` or `ce://llm/qwen4-local` in `/run/ce-os/cell-registry/`
//!     for a healthy local `Qwen4-35B-A3B` (`llama-server`) first ($0 local inference).
//!   - **Automatic OpenRouter fallback**: When local Qwen4-35B is offline, proxies seamlessly to
//!     `https://openrouter.ai/api/v1/chat/completions` with `qwen/qwen4-35b-a3b` using host-side
//!     `ce-key get OPENROUTER_API_KEY` (or `OPENROUTER_API_KEY` env var). The API key stays strictly
//!     inside this bridge process and is NEVER exposed to `opencode` or child agents!
//!   - Supports full OpenAI `tools` / `tool_choice` / `stream: true` SSE pass-through for unrestricted `opencode`.
//!
//! Commands:
//!   ce-openrouter-bridge serve [--bind 127.0.0.1:0] [--local-url <url>] [--model qwen/qwen4-35b-a3b]
//!   ce-openrouter-bridge status
//!   ce-openrouter-bridge ask [--system <sys>] <prompt>

use serde_json::{json, Value};
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static BRIDGE_INFERENCE_QUEUE: OnceLock<Mutex<()>> = OnceLock::new();

const OPENROUTER_BASE: &str = "https://openrouter.ai/api/v1";
const DEFAULT_MODEL: &str = "qwen/qwen4-35b-a3b";

#[derive(Clone)]
struct BridgeConfig {
    local_qwen4_url: Option<String>,
    openrouter_base: String,
    openrouter_key: Option<String>,
    default_model: String,
    registry_dir: PathBuf,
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

fn resolve_openrouter_key() -> Option<String> {
    if let Ok(k) = env::var("OPENROUTER_API_KEY") {
        let t = k.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    let mut candidates = vec!["ce-key".to_string(), "/usr/local/bin/ce-key".to_string()];
    if let Ok(home) = env::var("HOME") {
        if !home.trim().is_empty() {
            candidates.push(format!("{}/.local/bin/ce-key", home.trim_end_matches('/')));
        }
    }
    for bin in candidates {
        if let Ok(out) = Command::new(&bin).args(["get", "OPENROUTER_API_KEY"]).output() {
            if out.status.success() {
                let t = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !t.is_empty() {
                    return Some(t);
                }
            }
        }
    }
    None
}

fn discover_local_qwen4_url(explicit: Option<String>, rdir: &PathBuf) -> Option<String> {
    if let Some(u) = explicit {
        if !u.trim().is_empty() {
            return Some(u.trim_end_matches('/').to_string());
        }
    }
    if let Ok(u) = env::var("CE_LOCAL_QWEN4_URL") {
        if !u.trim().is_empty() {
            return Some(u.trim_end_matches('/').to_string());
        }
    }
    for fname in ["llm.qwen4.local.cell.json", "llm.qwen4.cell.json"] {
        let p = rdir.join(fname);
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(ep) = v["local_endpoint"].as_str().or_else(|| v["endpoint"].as_str()) {
                    let ep = ep.trim().trim_end_matches('/');
                    if !ep.is_empty() {
                        return Some(ep.to_string());
                    }
                }
            }
        }
    }
    None
}

fn probe_local_qwen4_healthy(local_url: &str) -> bool {
    let url = format!("{}/v1/models", local_url.trim_end_matches('/'));
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(800))
        .timeout_read(Duration::from_secs(2))
        .build();
    match agent.get(&url).call() {
        Ok(resp) if resp.status() == 200 => {
            if let Ok(txt) = resp.into_string() {
                let low = txt.to_ascii_lowercase();
                low.contains("qwen4") || low.contains("qwen-4")
            } else {
                false
            }
        }
        _ => false,
    }
}

/// Normalize client-requested model aliases (`qwen4-35b-a3b`, `qwen4-local`, etc.) to valid OpenRouter Qwen4 ID.
pub fn normalize_openrouter_model(requested: &str, default_model: &str) -> String {
    let r = requested.trim();
    if r.is_empty() || r == "qwen4-35b-a3b" || r == "qwen4-35b" || r == "qwen4-local" || r == "qwen4" {
        return default_model.to_string();
    }
    if r.starts_with("qwen/") {
        return r.to_string();
    }
    default_model.to_string()
}

fn read_http_request(stream: &mut TcpStream) -> Result<(String, String, Vec<u8>), String> {
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let mut req_line = String::new();
    reader
        .read_line(&mut req_line)
        .map_err(|e| format!("read req line: {e}"))?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let path = parts.next().unwrap_or("/").to_string();

    let mut content_len = 0usize;
    let mut is_chunked = false;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let vl = v.trim();
            if kl == "content-length" {
                content_len = vl.parse().unwrap_or(0);
            } else if kl == "transfer-encoding" && vl.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            }
        }
    }

    let mut body = Vec::new();
    if is_chunked {
        loop {
            let mut sz_line = String::new();
            if reader.read_line(&mut sz_line).unwrap_or(0) == 0 {
                break;
            }
            let sz_hex = sz_line.split(';').next().unwrap_or("").trim();
            let sz = usize::from_str_radix(sz_hex, 16).unwrap_or(0);
            if sz == 0 {
                let mut crlf = String::new();
                let _ = reader.read_line(&mut crlf);
                break;
            }
            let mut chunk = vec![0u8; sz];
            reader.read_exact(&mut chunk).map_err(|e| e.to_string())?;
            body.extend_from_slice(&chunk);
            let mut crlf = [0u8; 2];
            let _ = reader.read_exact(&mut crlf);
        }
    } else if content_len > 0 && content_len <= 16 * 1024 * 1024 {
        body.resize(content_len, 0);
        reader.read_exact(&mut body).map_err(|e| e.to_string())?;
    }
    Ok((method, path, body))
}

fn write_json_response(stream: &mut TcpStream, status: u16, body: &Value) {
    let bytes = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let hdr = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    let _ = stream.write_all(hdr.as_bytes());
    let _ = stream.write_all(&bytes);
    let _ = stream.flush();
}

fn probe_any_openai_healthy(base_url: &str) -> bool {
    let url = format!("{}/v1/models", base_url.trim_end_matches('/'));
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(600))
        .timeout_read(Duration::from_millis(1500))
        .build();
    matches!(agent.get(&url).call(), Ok(resp) if resp.status() == 200)
}

/// Discovers Tier-1b fast small local models, Tier-2 peer laptops (LAN/BT/ce-scale),
/// and Tier-3 mesh servers via emergent cell-registry & `ce-resolve` (zero hardcoded ports or hosts).
fn discover_cascade_peers(rdir: &PathBuf) -> Vec<(String, String, &'static str)> {
    let mut out: Vec<(String, String, &'static str)> = Vec::new();
    // Tier 1b: Local fast small model runtime (env or cell-registry or ce-resolve)
    let mut small_eps: Vec<String> = Vec::new();
    if let Ok(u) = env::var("CE_LOCAL_SMALL_LLM_URL") {
        let t = u.trim().trim_end_matches('/');
        if !t.is_empty() {
            small_eps.push(t.to_string());
        }
    }
    if let Ok(raw) = fs::read_to_string(rdir.join("llm.small.local.cell.json")) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(ep) = v["local_endpoint"].as_str().or_else(|| v["endpoint"].as_str()) {
                small_eps.push(ep.trim().trim_end_matches('/').to_string());
            }
        }
    }
    if let Ok(o) = Command::new("/usr/local/bin/ce-resolve").arg("ce://llm/small-local").output() {
        if o.status.success() {
            let ep = String::from_utf8_lossy(&o.stdout).trim().trim_end_matches('/').to_string();
            if ep.starts_with("http://") || ep.starts_with("https://") {
                small_eps.push(ep);
            }
        }
    }
    for ep in small_eps {
        if probe_any_openai_healthy(&ep) {
            out.push((ep, "qwen2.5-coder:1.5b".to_string(), "local-fast-small"));
            break;
        }
    }
    // Tier 2: Paired peer laptops from cluster-peers.json
    if let Ok(raw) = fs::read_to_string(rdir.join("cluster-peers.json")) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(peers) = v["peers"].as_array().or_else(|| v.as_array()) {
                for p in peers.iter().take(4) {
                    if let Some(ep) = p["llm_endpoint"].as_str().or_else(|| p["endpoint"].as_str()) {
                        let clean = ep.trim().trim_end_matches('/');
                        if (clean.starts_with("http://") || clean.starts_with("https://"))
                            && probe_any_openai_healthy(clean)
                        {
                            out.push((clean.to_string(), "qwen4-35b-a3b".into(), "mesh-peer-laptop"));
                        }
                    }
                }
            }
        }
    }
    // Tier 3: Emergent mesh peers & mesh servers via ce-resolve
    for uri in ["ce://llm/mesh", "ce://llm/mesh-server"] {
        if let Ok(o) = Command::new("/usr/local/bin/ce-resolve").arg(uri).output() {
            if o.status.success() {
                let ep = String::from_utf8_lossy(&o.stdout).trim().trim_end_matches('/').to_string();
                if (ep.starts_with("http://") || ep.starts_with("https://"))
                    && probe_any_openai_healthy(&ep)
                {
                    out.push((ep, "qwen4-35b-a3b".into(), "mesh-server"));
                }
            }
        }
    }
    out
}

fn handle_chat_completions(stream: &mut TcpStream, body: &[u8], cfg: &BridgeConfig) {
    let _queue_lock = BRIDGE_INFERENCE_QUEUE
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let mut payload: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => {
            write_json_response(stream, 400, &json!({"error": {"message": format!("invalid json: {e}")}}));
            return;
        }
    };
    let is_stream = payload["stream"].as_bool().unwrap_or(false);
    let req_model = payload["model"].as_str().unwrap_or("").to_string();

    // Queued 4-tier cascade:
    //   1a. Local Qwen4-35B ($0)
    //   1b. Local fast small model (Qwen2.5-Coder-1.5B / SmolLM2) ($0)
    //   2.  Peer laptops on LAN/Bluetooth/ce-scale ($0)
    //   3.  Mesh servers (debian / foreman-ops-1) ($0)
    //   4.  Fast Cloud API fallback (OpenRouter)
    let local_cand = discover_local_qwen4_url(cfg.local_qwen4_url.clone(), &cfg.registry_dir);
    let route = if let Some(ref lurl) = local_cand.filter(|u| probe_local_qwen4_healthy(u)) {
        Some((
            format!("{lurl}/v1/chat/completions"),
            None,
            "local-qwen4-35b",
            if req_model.is_empty() {
                "qwen4-35b-a3b".to_string()
            } else {
                req_model.clone()
            },
        ))
    } else if let Some((peer_ep, peer_model, peer_label)) =
        discover_cascade_peers(&cfg.registry_dir).into_iter().next()
    {
        Some((
            format!("{peer_ep}/v1/chat/completions"),
            None,
            peer_label,
            if req_model.is_empty() { peer_model } else { req_model.clone() },
        ))
    } else if let Some(ref key) = cfg.openrouter_key {
        Some((
            format!("{}/chat/completions", cfg.openrouter_base.trim_end_matches('/')),
            Some(format!("Bearer {key}")),
            "openrouter-cloud-fallback",
            normalize_openrouter_model(&req_model, &cfg.default_model),
        ))
    } else {
        None
    };

    let Some((target_url, auth_header, route_label, final_model)) = route else {
        write_json_response(
            stream,
            503,
            &json!({"error": {"message": "no local model, mesh peer, or cloud key configured yet — start local Qwen4/SmolLM2 or top up via M-Pesa in the AI tab"}}),
        );
        return;
    };

    payload["model"] = Value::String(final_model.clone());

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(180))
        .build();
    let mut req = agent
        .post(&target_url)
        .set("Content-Type", "application/json")
        .set("HTTP-Referer", "https://ce-net.com")
        .set("X-Title", "ce-os Kindly + opencode Qwen4 Bridge");
    if let Some(ref auth) = auth_header {
        req = req.set("Authorization", auth);
    }

    match req.send_json(payload) {
        Ok(resp) => {
            let status = resp.status();
            let ctype = resp
                .header("content-type")
                .unwrap_or(if is_stream { "text/event-stream" } else { "application/json" })
                .to_string();

            if is_stream || ctype.contains("text/event-stream") {
                let hdr = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nX-CE-Route: {route_label}\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(hdr.as_bytes());
                let mut reader = resp.into_reader();
                let mut buf = [0u8; 4096];
                while let Ok(n) = reader.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    if stream.write_all(&buf[..n]).is_err() {
                        break;
                    }
                    let _ = stream.flush();
                }
            } else {
                let mut resp_bytes = Vec::new();
                let _ = resp.into_reader().read_to_end(&mut resp_bytes);
                let hdr = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nX-CE-Route: {route_label}\r\nConnection: close\r\n\r\n",
                    resp_bytes.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(&resp_bytes);
                let _ = stream.flush();
            }
        }
        Err(ureq::Error::Status(code, resp)) => {
            let err_body = resp.into_string().unwrap_or_else(|_| "upstream error".into());
            let hdr = format!(
                "HTTP/1.1 {code} Upstream Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                err_body.len()
            );
            let _ = stream.write_all(hdr.as_bytes());
            let _ = stream.write_all(err_body.as_bytes());
            let _ = stream.flush();
        }
        Err(e) => {
            write_json_response(
                stream,
                502,
                &json!({"error": {"message": format!("bridge upstream error ({route_label}): {e}")}}),
            );
        }
    }
}

fn handle_connection(mut stream: TcpStream, cfg: Arc<BridgeConfig>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(180)));

    let Ok((method, path, body)) = read_http_request(&mut stream) else {
        return;
    };
    let clean_path = path.split('?').next().unwrap_or("/");

    match (method.as_str(), clean_path) {
        ("GET", "/health") => {
            let local_url = discover_local_qwen4_url(cfg.local_qwen4_url.clone(), &cfg.registry_dir);
            let local_healthy = local_url.as_deref().map(probe_local_qwen4_healthy).unwrap_or(false);
            write_json_response(
                &mut stream,
                200,
                &json!({
                    "ok": local_healthy || cfg.openrouter_key.is_some(),
                    "ce_uri": "ce://llm/openrouter-bridge",
                    "local_qwen4_ready": local_healthy,
                    "openrouter_configured": cfg.openrouter_key.is_some(),
                    "active_route": if local_healthy { "local-qwen4-35b" } else { "openrouter-qwen4-35b" },
                    "default_model": cfg.default_model,
                }),
            );
        }
        ("GET", "/v1/models") | ("GET", "/models") => {
            write_json_response(
                &mut stream,
                200,
                &json!({
                    "object": "list",
                    "data": [
                        {"id": "qwen4-35b-a3b", "object": "model", "owned_by": "ce-os-bridge"},
                        {"id": cfg.default_model, "object": "model", "owned_by": "openrouter"}
                    ]
                }),
            );
        }
        ("POST", "/v1/chat/completions") | ("POST", "/chat/completions") => {
            handle_chat_completions(&mut stream, &body, &cfg);
        }
        _ => {
            write_json_response(&mut stream, 404, &json!({"error": {"message": "not found"}}));
        }
    }
}

fn register_bridge(rdir: &PathBuf, port: u16, model: &str) {
    let _ = fs::create_dir_all(rdir);
    let ep = format!("http://127.0.0.1:{port}");
    let rec = json!({
        "schema": "ce-os/cell-registry@1",
        "cap": "llm.openrouter.bridge",
        "ce_uri": "ce://llm/openrouter-bridge",
        "endpoint": ep,
        "local_endpoint": ep,
        "openai_base_url": format!("{ep}/v1"),
        "default_model": model,
        "status": "live",
        "pid": std::process::id(),
        "updated_unix": now_unix(),
    });
    let dst = rdir.join("llm.openrouter.bridge.cell.json");
    let tmp = rdir.join("llm.openrouter.bridge.cell.json.tmp");
    if fs::write(&tmp, serde_json::to_string_pretty(&rec).unwrap() + "\n").is_ok() {
        let _ = fs::rename(&tmp, &dst);
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("status");

    let rdir = reg_dir();
    let openrouter_key = resolve_openrouter_key();
    let openrouter_base = env::var("CE_OPENROUTER_URL").unwrap_or_else(|_| OPENROUTER_BASE.into());
    let default_model = env::var("CE_QWEN4_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.into());

    match cmd {
        "status" => {
            let local_url = discover_local_qwen4_url(None, &rdir);
            let local_ready = local_url.as_deref().map(probe_local_qwen4_healthy).unwrap_or(false);
            let reg_ep = fs::read_to_string(rdir.join("llm.openrouter.bridge.cell.json"))
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| v["openai_base_url"].as_str().map(String::from));
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "ok": local_ready || openrouter_key.is_some(),
                    "ce_uri": "ce://llm/openrouter-bridge",
                    "local_qwen4_ready": local_ready,
                    "openrouter_key_present": openrouter_key.is_some(),
                    "default_model": default_model,
                    "registered_openai_base_url": reg_ep,
                }))
                .unwrap()
            );
        }
        "serve" => {
            let mut bind = "127.0.0.1:0".to_string();
            let mut local_override = None;
            let mut model = default_model;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--bind" if i + 1 < args.len() => {
                        bind = args[i + 1].clone();
                        i += 2;
                    }
                    "--local-url" if i + 1 < args.len() => {
                        local_override = Some(args[i + 1].clone());
                        i += 2;
                    }
                    "--model" if i + 1 < args.len() => {
                        model = args[i + 1].clone();
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            let listener = match TcpListener::bind(&bind) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("[ce-openrouter-bridge] bind {bind} failed: {e}");
                    std::process::exit(1);
                }
            };
            let port = listener.local_addr().unwrap().port();
            register_bridge(&rdir, port, &model);
            let cfg = Arc::new(BridgeConfig {
                local_qwen4_url: local_override,
                openrouter_base,
                openrouter_key,
                default_model: model.clone(),
                registry_dir: rdir,
            });
            eprintln!(
                "[ce-openrouter-bridge] listening on http://127.0.0.1:{port}/v1 (ce://llm/openrouter-bridge, model={model}, openrouter_ready={})",
                cfg.openrouter_key.is_some()
            );
            for incoming in listener.incoming() {
                let Ok(stream) = incoming else { continue };
                let c = Arc::clone(&cfg);
                thread::spawn(move || handle_connection(stream, c));
            }
        }
        "ask" => {
            let mut system = String::from("You are Kindly, the AI & Foreman assistant on ce-os (never Leif).");
            let mut prompt_parts = Vec::new();
            let mut i = 1;
            while i < args.len() {
                if args[i] == "--system" && i + 1 < args.len() {
                    system = args[i + 1].clone();
                    i += 2;
                } else {
                    prompt_parts.push(args[i].clone());
                    i += 1;
                }
            }
            let prompt = prompt_parts.join(" ");
            if prompt.trim().is_empty() {
                eprintln!("Usage: ce-openrouter-bridge ask [--system <sys>] <prompt>");
                std::process::exit(2);
            }
            let base = fs::read_to_string(rdir.join("llm.openrouter.bridge.cell.json"))
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| v["openai_base_url"].as_str().map(String::from))
                .unwrap_or_else(|| openrouter_base.clone());
            let mut req = ureq::post(&format!("{}/chat/completions", base.trim_end_matches('/')))
                .set("Content-Type", "application/json");
            if base.contains("openrouter.ai") {
                if let Some(ref k) = openrouter_key {
                    req = req.set("Authorization", &format!("Bearer {k}"));
                }
            }
            match req.send_json(json!({
                "model": default_model,
                "messages": [
                    {"role": "system", "content": system},
                    {"role": "user", "content": prompt}
                ],
                "stream": false
            })) {
                Ok(resp) => {
                    let v: Value = resp.into_json().unwrap_or_default();
                    let content = v["choices"][0]["message"]["content"]
                        .as_str()
                        .unwrap_or("")
                        .trim();
                    println!("{content}");
                }
                Err(e) => {
                    eprintln!("[ce-openrouter-bridge] ask failed: {e}");
                    std::process::exit(1);
                }
            }
        }
        _ => {
            eprintln!("Usage: ce-openrouter-bridge [serve | status | ask]");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bridge_local_fallback_and_models_endpoint() {
        // Spin up a mock OpenRouter server on ephemeral localhost port
        let mock_upstream = TcpListener::bind("127.0.0.1:0").unwrap();
        let mock_port = mock_upstream.local_addr().unwrap().port();
        thread::spawn(move || {
            if let Ok((mut s, _)) = mock_upstream.accept() {
                let _ = read_http_request(&mut s);
                let body = json!({
                    "id": "chatcmpl-test",
                    "object": "chat.completion",
                    "model": "qwen/qwen4-35b-a3b",
                    "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok-from-qwen4"}, "finish_reason": "stop"}]
                });
                write_json_response(&mut s, 200, &body);
            }
        });

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let bridge_port = listener.local_addr().unwrap().port();
        let cfg = Arc::new(BridgeConfig {
            local_qwen4_url: None,
            openrouter_base: format!("http://127.0.0.1:{mock_port}"),
            openrouter_key: Some("test-key-redacted".into()),
            default_model: DEFAULT_MODEL.into(),
            registry_dir: PathBuf::from("/dev/shm/ce-bridge-test-reg"),
        });
        thread::spawn(move || {
            for incoming in listener.incoming().take(3) {
                if let Ok(s) = incoming {
                    handle_connection(s, Arc::clone(&cfg));
                }
            }
        });

        let models: Value = ureq::get(&format!("http://127.0.0.1:{bridge_port}/v1/models"))
            .call()
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(models["data"][0]["id"], "qwen4-35b-a3b");

        let chat: Value = ureq::post(&format!("http://127.0.0.1:{bridge_port}/v1/chat/completions"))
            .send_json(json!({
                "model": "qwen4-35b-a3b",
                "messages": [{"role": "user", "content": "ping"}]
            }))
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(chat["choices"][0]["message"]["content"], "ok-from-qwen4");
    }

    #[test]
    fn test_model_normalization() {
        assert_eq!(normalize_openrouter_model("qwen4-35b-a3b", DEFAULT_MODEL), "qwen/qwen4-35b-a3b");
        assert_eq!(normalize_openrouter_model("qwen/qwen4-max", DEFAULT_MODEL), "qwen/qwen4-max");
    }
}
