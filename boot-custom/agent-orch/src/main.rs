//! `ce-agent` — Open-Source Pure-Rust Foreman-Style Agent Orchestrator & Recursive Loop Runner.
//! Capability: `ai.agent.orch` (`ce://agents/orch`).
//!
//! Makes autonomous AI trivial on every `ce-os` laptop:
//!   - `ce-agent do "<task>" [--cwd <dir>] [--provider <p>] [--model <m>] [--on <host|auto>]`
//!       Launches a background `pi` agent task with full coding tools (read/bash/edit/write),
//!       ce:// capability awareness, and ZERO output truncation.
//!   - `ce-agent loop "<goal>" [--max-iters 4] [--cwd <dir>]`
//!       Runs a Foreman-style recursive Build -> Verify -> Improve loop until verified `<DONE>`.
//!   - `ce-agent ls` / `ce-agent status <id>` / `ce-agent tail <id>` / `ce-agent wait <id>`
//!   - `ce-agent serve --bind 0.0.0.0:0`
//!       Announces `ce://agents/orch` on an ephemeral port for `ce-chat`, `ce://ops/dashboard`,
//!       and sibling laptops across the cluster.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TASKS_DIR: &str = "/var/lib/ce-os/agents/tasks";
const JOBS_LOG: &str = "/var/lib/ce-os/jobs/jobs.jsonl";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRecord {
    pub id: String,
    pub mode: String, // "do" | "loop"
    pub prompt: String,
    pub cwd: String,
    pub host: String,
    pub provider: String,
    pub model: String,
    pub max_iters: u32,
    pub current_iter: u32,
    pub status: String, // "queued" | "running" | "done" | "failed"
    pub exit_code: Option<i32>,
    pub created_unix: u64,
    pub updated_unix: u64,
    pub output_path: String,
    pub summary: String,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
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

fn task_dir(id: &str) -> PathBuf {
    Path::new(TASKS_DIR).join(id)
}

fn save_task(rec: &TaskRecord) {
    let dir = task_dir(&rec.id);
    let _ = fs::create_dir_all(&dir);
    let tmp = dir.join("task.json.tmp");
    let dst = dir.join("task.json");
    if fs::write(&tmp, serde_json::to_string_pretty(rec).unwrap() + "\n").is_ok() {
        let _ = fs::rename(&tmp, &dst);
    }
}

fn load_task(id: &str) -> Option<TaskRecord> {
    let raw = fs::read_to_string(task_dir(id).join("task.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

fn list_tasks() -> Vec<TaskRecord> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(TASKS_DIR) else {
        return out;
    };
    for ent in rd.flatten() {
        if let Ok(raw) = fs::read_to_string(ent.path().join("task.json")) {
            if let Ok(rec) = serde_json::from_str::<TaskRecord>(&raw) {
                out.push(rec);
            }
        }
    }
    out.sort_by(|a, b| b.created_unix.cmp(&a.created_unix));
    out
}

fn log_dashboard_job(kind: &str, title: &str, status: &str, detail: &str, url: &str) {
    let p = Path::new(JOBS_LOG);
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let line = json!({
        "ts": now_unix(),
        "host": hostname(),
        "kind": kind,
        "title": title,
        "status": status,
        "detail": detail.chars().take(360).collect::<String>(),
        "url": url,
    })
    .to_string();
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{line}");
    }
}

fn live_ce_env_prompt() -> String {
    let caps = Command::new("/usr/local/bin/ce-resolve")
        .arg("list")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_else(|| "[]".to_string());
    let peers = fs::read_to_string("/run/ce-os/cluster-peers.json").unwrap_or_else(|_| "{}".to_string());
    format!(
         "You are an autonomous ce-net engineering agent (Kindly / Foreman) running inside the Pi harness on host `{}`.\n\
         You have full read, write, edit, bash, and ce:// protocol tools. Always complete the ENTIRE task cleanly without truncating files or responses.\n\
         Core ce-net rules:\n\
         1. Always address services via clean ce:// URIs (`ce-resolve <ce://uri>`, `ce-resolve list`), NEVER hardcode ports.\n\
         2. NEVER emit, host, save, or open raw-IP or raw-port links (`http://<ip>:<port>`, `ce://web/<ip>:<port>/` — causes TLS handshake errors). ALWAYS host websites/apps with `ce-deploy <dir> --name <slug>` to **`https://<slug>.ce-net.com/`** (valid Cloudflare TLS) AND **`ce://site/<slug>`**, and ALWAYS verify `curl -fsSL https://<slug>.ce-net.com/` returns HTTP 200 + valid rendered HTML before declaring a site done.\n\
         3. Build `.cell/`-native services (`.cell/dna.json`, ephemeral `:0` bind, announce to `/run/ce-os/cell-registry/<cap>.cell.json`).\n\
         4. Identity rule: Kindly is the AI & Foreman assistant helping users build and discover open-source projects; Leif is the human owner & founder. NEVER impersonate Leif.\n\
         5. Sync models/cells/skills over LAN via `ce-peer-sync discover|pull` (`ce://sync/peer`) instead of re-downloading from the internet.\n\
         6. Spawn sub-tasks or recursive loops via `ce-agent do \"<task>\"` or `ce-agent loop \"<goal>\"`.\n\
         7. Read your installed skills in `~/.agents/skills/` (`ce-net-architecture`, `ce-net-compute-fleet`, `ce-net-build-and-deploy`, `ce-net-agent-orchestration`).\n\n\
         Live ce:// capabilities on this node:\n{}\n\n\
         Live sibling cluster peers:\n{}\n",
        hostname(),
        caps.chars().take(3000).collect::<String>(),
        peers.chars().take(1500).collect::<String>()
    )
}

fn choose_default_provider_model() -> (String, String) {
    // Check if local ce://llm/qwen4-local is serving real Qwen4; otherwise use ce-api-qwen4
    if let Ok(out) = Command::new("/usr/local/bin/ce-resolve")
        .args(["fetch", "ce://llm/qwen4-local/v1/models"])
        .output()
    {
        if out.status.success() {
            let body = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
            if body.contains("qwen4") {
                return ("ce-local-qwen4".into(), "qwen4-35b-a3b".into());
            }
        }
    }
    ("ce-api-qwen4".into(), "qwen/qwen4-35b-a3b".into())
}

fn run_pi_once(cwd: &str, provider: &str, model: &str, sys_prompt: &str, prompt: &str) -> (i32, String, String) {
    let mut cmd = Command::new("/usr/local/bin/pi");
    cmd.current_dir(cwd)
        .args([
            "-p",
            "--no-session",
            "--provider",
            provider,
            "--model",
            model,
            "--thinking",
            "low",
            "--append-system-prompt",
            sys_prompt,
            prompt,
        ])
        .env("PATH", "/opt/node22/bin:/usr/local/bin:/usr/bin:/bin")
        .env("HOME", env::var("HOME").unwrap_or_else(|_| "/home/defab".into()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match cmd.output() {
        Ok(o) => (
            o.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&o.stdout).to_string(),
            String::from_utf8_lossy(&o.stderr).to_string(),
        ),
        Err(e) => (-1, String::new(), format!("failed to launch pi: {e}")),
    }
}

fn execute_worker(id: &str) {
    let Some(mut rec) = load_task(id) else {
        eprintln!("ce-agent: unknown task {id}");
        std::process::exit(1);
    };
    rec.status = "running".into();
    rec.updated_unix = now_unix();
    save_task(&rec);
    log_dashboard_job(
        "pi-agent",
        &format!("[{}] {}", rec.mode, rec.prompt.chars().take(72).collect::<String>()),
        "running",
        &format!("task={} provider={}/{}", rec.id, rec.provider, rec.model),
        "",
    );

    let out_file = PathBuf::from(&rec.output_path);
    let _ = fs::write(&out_file, format!("# ce-agent task `{}`\n\nPrompt: {}\nProvider: {}/{}\nCWD: {}\n\n---\n\n", rec.id, rec.prompt, rec.provider, rec.model, rec.cwd));
    let sys = live_ce_env_prompt();

    let mut final_code = 0;
    let mut last_reply = String::new();
    let max_iters = rec.max_iters.max(1);

    for iter in 1..=max_iters {
        rec.current_iter = iter;
        rec.updated_unix = now_unix();
        save_task(&rec);

        let iter_prompt = if rec.mode == "loop" {
            if iter == 1 {
                format!(
                    "Goal: {}\n\nIteration 1/{}: Build the solution cleanly, write real verified files/code, test it, and verify every artifact. When the goal is 100% complete and verified with real command output, end your response with `<DONE>`.",
                    rec.prompt, max_iters
                )
            } else {
                format!(
                    "Goal: {}\n\nIteration {}/{}: Inspect what was built in `{}` from the previous iteration, scrutinize for any missing pieces, bugs, truncation, or unverified claims, fix them, re-verify with real commands, and end with `<DONE>` only when genuinely complete.",
                    rec.prompt, iter, max_iters, rec.cwd
                )
            }
        } else {
            rec.prompt.clone()
        };

        let (code, raw_stdout, stderr) = run_pi_once(&rec.cwd, &rec.provider, &rec.model, &sys, &iter_prompt);
        let stdout = sanitize_raw_ip_ce_web_links(&raw_stdout);
        final_code = code;
        last_reply = stdout.clone();

        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&out_file) {
            let _ = writeln!(f, "## Iteration {iter}/{max_iters} (exit={code})\n\n{stdout}");
            if !stderr.trim().is_empty() {
                let _ = writeln!(f, "\n### stderr\n```\n{stderr}\n```");
            }
            let _ = writeln!(f, "\n---\n");
        }

        if rec.mode != "loop" || (code == 0 && stdout.contains("<DONE>")) {
            break;
        }
    }

    rec.exit_code = Some(final_code);
    rec.status = if final_code == 0 { "done".into() } else { "failed".into() };
    rec.updated_unix = now_unix();
    rec.summary = last_reply
        .lines()
        .filter(|l| !l.trim().is_empty())
        .rev()
        .take(3)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" | ")
        .chars()
        .take(300)
        .collect();
    save_task(&rec);

    log_dashboard_job(
        "pi-agent",
        &format!("[{}] {}", rec.mode, rec.prompt.chars().take(72).collect::<String>()),
        &rec.status,
        &format!("task={} iters={}/{} {}", rec.id, rec.current_iter, rec.max_iters, rec.summary),
        "",
    );
}

fn spawn_local_task(mode: &str, prompt: &str, cwd: &str, provider: Option<String>, model: Option<String>, max_iters: u32) -> Result<TaskRecord, String> {
    fs::create_dir_all(TASKS_DIR).map_err(|e| e.to_string())?;
    fs::create_dir_all(cwd).map_err(|e| e.to_string())?;
    let (def_prov, def_mod) = choose_default_provider_model();
    let prov = provider.unwrap_or(def_prov);
    let mdl = model.unwrap_or(def_mod);
    let id = format!("t-{}", now_ms());
    let out_path = task_dir(&id).join("output.md").display().to_string();
    let rec = TaskRecord {
        id: id.clone(),
        mode: mode.into(),
        prompt: prompt.into(),
        cwd: cwd.into(),
        host: hostname(),
        provider: prov,
        model: mdl,
        max_iters: max_iters.max(1),
        current_iter: 0,
        status: "queued".into(),
        exit_code: None,
        created_unix: now_unix(),
        updated_unix: now_unix(),
        output_path: out_path,
        summary: String::new(),
    };
    save_task(&rec);

    let exe = env::current_exe().unwrap_or_else(|_| PathBuf::from("/usr/local/bin/ce-agent"));
    Command::new(exe)
        .args(["_worker", &id])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to spawn background worker: {e}"))?;

    Ok(rec)
}

fn sh_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

fn dispatch_to_peer(target_host: &str, mode: &str, prompt: &str, cwd: &str, max_iters: u32) -> Result<Value, String> {
    let raw = fs::read_to_string("/run/ce-os/cluster-peers.json").map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let peers = v["peers"].as_array().ok_or("no peers")?;
    let chosen = peers
        .iter()
        .find(|p| {
            let h = p["hostname"].as_str().unwrap_or("");
            let ip = p["ip"].as_str().unwrap_or("");
            if target_host == "auto" {
                p["self"].as_bool() != Some(true)
            } else {
                h == target_host || ip == target_host
            }
        })
        .ok_or_else(|| format!("peer '{target_host}' not found in cluster"))?;
    let ip = chosen["ip"].as_str().ok_or("missing peer ip")?;
    let port = chosen["port"].as_u64().ok_or("missing peer port")?;
    let cap = fs::read_to_string("/etc/ce-os/identity/org-cluster.cap")
        .map_err(|_| "missing /etc/ce-os/identity/org-cluster.cap".to_string())?
        .trim()
        .to_string();

    let inner = format!(
        "ce-agent {} {} --cwd {} --max-iters {}",
        mode,
        sh_single_quote(prompt),
        sh_single_quote(cwd),
        max_iters
    );
    let argv = vec!["su".into(), "-".into(), "defab".into(), "-c".into(), inner];
    let body = json!({"argv": argv}).to_string();

    let out = Command::new("curl")
        .args([
            "--noproxy", "*", "-fsS", "--max-time", "15",
            "-X", "POST",
            "-H", &format!("Authorization: Bearer {cap}"),
            "-H", "Content-Type: application/json",
            "--data-binary", &body,
            &format!("http://{ip}:{port}/v1/task/run"),
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("peer dispatch failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    let resp: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    Ok(resp)
}

fn write_json_resp(stream: &mut TcpStream, code: u16, reason: &str, body: &Value) {
    let data = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let hdr = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        data.len()
    );
    let _ = stream.write_all(hdr.as_bytes());
    let _ = stream.write_all(&data);
    let _ = stream.flush();
}

fn announce(registry_dir: &Path, endpoint: &str, host: &str) {
    let _ = fs::create_dir_all(registry_dir);
    let advert = json!({
        "schema": "ce-cell-registry/v1",
        "cap": "ai.agent.orch",
        "capability": "ai.agent.orch",
        "ce_uri": "ce://agents/orch",
        "cell_uri": "ce://agents/orch",
        "endpoint": endpoint,
        "hostname": host,
        "status": "live",
        "github_url": "https://github.com/Leif-Rydenfalk/ce-os-linux/tree/main/boot-custom/agent-orch",
        "ts_unix": now_unix()
    });
    let tmp = registry_dir.join("ai.agent.orch.cell.json.tmp");
    let dst = registry_dir.join("ai.agent.orch.cell.json");
    if fs::write(&tmp, serde_json::to_string_pretty(&advert).unwrap() + "\n").is_ok() {
        let _ = fs::rename(&tmp, &dst);
    }
}

fn handle_http(mut stream: TcpStream) {
    let peer_is_loopback = stream
        .peer_addr()
        .map(|a| a.ip().is_loopback())
        .unwrap_or(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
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
    let (method, path) = (parts[0], parts[1]);
    let mut headers = HashMap::new();
    let mut content_len = 0usize;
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
            let kl = k.trim().to_ascii_lowercase();
            let vt = v.trim().to_string();
            if kl == "content-length" {
                content_len = vt.parse().unwrap_or(0);
            }
            headers.insert(kl, vt);
        }
    }
    let mut body = vec![0u8; content_len.min(1024 * 1024)];
    if !body.is_empty() {
        let _ = reader.read_exact(&mut body);
    }

    match (method, path) {
        ("GET", "/health") => write_json_resp(&mut stream, 200, "OK", &json!({"ok": true, "cap": "ai.agent.orch", "ce_uri": "ce://agents/orch", "hostname": hostname()})),
        ("GET", "/v1/tasks") => write_json_resp(&mut stream, 200, "OK", &json!({"ok": true, "tasks": list_tasks()})),
        ("GET", p) if p.starts_with("/v1/tasks/") => {
            let id = &p["/v1/tasks/".len()..];
            match load_task(id) {
                Some(rec) => {
                    let output = fs::read_to_string(&rec.output_path).unwrap_or_default();
                    write_json_resp(&mut stream, 200, "OK", &json!({"ok": true, "task": rec, "output": output}));
                }
                None => write_json_resp(&mut stream, 404, "Not Found", &json!({"error": "task not found"})),
            }
        }
        ("POST", "/v1/tasks/do") | ("POST", "/v1/tasks/loop") => {
            if !peer_is_loopback {
                write_json_resp(&mut stream, 403, "Forbidden", &json!({"error": "loopback only; use ce-cap-exec for cross-node dispatch"}));
                return;
            }
            let payload: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
            let prompt = payload["prompt"].as_str().unwrap_or("").trim();
            if prompt.is_empty() {
                write_json_resp(&mut stream, 400, "Bad Request", &json!({"error": "prompt required"}));
                return;
            }
            let mode = if path.ends_with("/loop") { "loop" } else { "do" };
            let cwd = payload["cwd"].as_str().unwrap_or("/home/defab/dev");
            let max_iters = payload["max_iters"].as_u64().unwrap_or(if mode == "loop" { 3 } else { 1 }) as u32;
            let prov = payload["provider"].as_str().map(String::from);
            let mdl = payload["model"].as_str().map(String::from);
            match spawn_local_task(mode, prompt, cwd, prov, mdl, max_iters) {
                Ok(rec) => write_json_resp(&mut stream, 200, "OK", &json!({"ok": true, "task": rec})),
                Err(e) => write_json_resp(&mut stream, 500, "Internal Server Error", &json!({"error": e})),
            }
        }
        _ => write_json_resp(&mut stream, 404, "Not Found", &json!({"error": "unknown endpoint"})),
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("_worker") if args.len() >= 2 => execute_worker(&args[1]),
        Some("do") | Some("loop") => {
            let mode = args[0].as_str();
            let mut prompt = String::new();
            let mut cwd = env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "/home/defab/dev".into());
            let mut provider = None;
            let mut model = None;
            let mut on_host: Option<String> = None;
            let mut max_iters: u32 = if mode == "loop" { 3 } else { 1 };
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--cwd" if i + 1 < args.len() => { cwd = args[i + 1].clone(); i += 2; }
                    "--provider" if i + 1 < args.len() => { provider = Some(args[i + 1].clone()); i += 2; }
                    "--model" if i + 1 < args.len() => { model = Some(args[i + 1].clone()); i += 2; }
                    "--on" if i + 1 < args.len() => { on_host = Some(args[i + 1].clone()); i += 2; }
                    "--max-iters" if i + 1 < args.len() => { max_iters = args[i + 1].parse().unwrap_or(max_iters); i += 2; }
                    s if !s.starts_with("--") && prompt.is_empty() => { prompt = s.to_string(); i += 1; }
                    _ => i += 1,
                }
            }
            if prompt.is_empty() {
                eprintln!("usage: ce-agent {mode} \"<task>\" [--cwd <dir>] [--on auto|<host>] [--max-iters N]");
                std::process::exit(1);
            }
            if let Some(ref peer) = on_host {
                match dispatch_to_peer(peer, mode, &prompt, &cwd, max_iters) {
                    Ok(v) => println!("{}", serde_json::to_string_pretty(&v).unwrap()),
                    Err(e) => { eprintln!("ce-agent: {e}"); std::process::exit(1); }
                }
                return;
            }
            match spawn_local_task(mode, &prompt, &cwd, provider, model, max_iters) {
                Ok(rec) => println!("{}", serde_json::to_string_pretty(&rec).unwrap()),
                Err(e) => { eprintln!("ce-agent: {e}"); std::process::exit(1); }
            }
        }
        Some("ls") => {
            println!("{}", serde_json::to_string_pretty(&list_tasks()).unwrap());
        }
        Some("status") if args.len() >= 2 => match load_task(&args[1]) {
            Some(rec) => println!("{}", serde_json::to_string_pretty(&rec).unwrap()),
            None => { eprintln!("task not found: {}", args[1]); std::process::exit(1); }
        },
        Some("tail") if args.len() >= 2 => match load_task(&args[1]) {
            Some(rec) => {
                let txt = fs::read_to_string(&rec.output_path).unwrap_or_default();
                print!("{txt}");
            }
            None => { eprintln!("task not found: {}", args[1]); std::process::exit(1); }
        },
        Some("wait") if args.len() >= 2 => {
            let id = &args[1];
            loop {
                match load_task(id) {
                    Some(rec) if rec.status == "done" || rec.status == "failed" => {
                        println!("{}", serde_json::to_string_pretty(&rec).unwrap());
                        std::process::exit(if rec.status == "done" { 0 } else { 1 });
                    }
                    Some(_) => thread::sleep(Duration::from_secs(2)),
                    None => { eprintln!("task not found: {id}"); std::process::exit(1); }
                }
            }
        }
        Some("serve") => {
            let mut bind = "0.0.0.0:0".to_string();
            let mut reg_dir = PathBuf::from("/run/ce-os/cell-registry");
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--bind" if i + 1 < args.len() => { bind = args[i + 1].clone(); i += 2; }
                    "--registry-dir" if i + 1 < args.len() => { reg_dir = PathBuf::from(&args[i + 1]); i += 2; }
                    _ => i += 1,
                }
            }
            let listener = TcpListener::bind(&bind).expect("bind failed");
            let port = listener.local_addr().unwrap().port();
            let endpoint = format!("http://{}:{port}", local_lan_ip());
            let host = hostname();
            announce(&reg_dir, &endpoint, &host);
            println!("{}", json!({"ok": true, "cap": "ai.agent.orch", "ce_uri": "ce://agents/orch", "endpoint": endpoint}));
            let reg_c = reg_dir.clone();
            let ep_c = endpoint.clone();
            let h_c = host.clone();
            thread::spawn(move || loop {
                thread::sleep(Duration::from_secs(60));
                announce(&reg_c, &ep_c, &h_c);
            });
            for conn in listener.incoming().flatten() {
                thread::spawn(move || handle_http(conn));
            }
        }
        _ => {
            eprintln!("ce-agent — Foreman-style Pi Background Task & Recursive Loop Orchestrator (ce://agents/orch)\n\nCommands:\n  ce-agent do \"<task>\" [--cwd <dir>] [--on auto|<host>]   Start background Pi agent task\n  ce-agent loop \"<goal>\" [--max-iters 3] [--cwd <dir>]    Run recursive Build->Verify->Fix loop\n  ce-agent ls                                              List all tasks\n  ce-agent status <id>                                     Show task JSON status\n  ce-agent tail <id>                                       Print COMPLETE untruncated task output\n  ce-agent wait <id>                                       Wait until task completes\n  ce-agent serve [--bind 0.0.0.0:0]                        Run ce://agents/orch daemon");
            std::process::exit(1);
        }
    }
}

/// Sanitize agent text so broken `ce://web/<raw-ip>[:<port>]/...` links NEVER leak to users.
/// - `ce://web/<ip>:<port>/sites/<slug>[/<tail>]` -> `ce://site/<slug>[/<tail>]`
/// - Other raw-IP `ce://web/<ip>:<port>/...` -> resolved via `ce-resolve canonicalize` or replaced
///   with an explicit reminder to deploy via `ce-deploy --name <slug>`.
fn sanitize_raw_ip_ce_web_links(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("ce://web/").or_else(|| rest.find("cell://web/")) {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let end = after
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | '`' | '<' | '>'))
            .unwrap_or(after.len());
        let token = &after[..end];
        let trimmed = token.trim_end_matches(|c: char| matches!(c, '.' | ',' | ';' | ':'));
        let trailing = &token[trimmed.len()..];
        let body = trimmed
            .strip_prefix("ce://web/")
            .or_else(|| trimmed.strip_prefix("cell://web/"))
            .unwrap_or("");
        let (auth, path) = match body.split_once('/') {
            Some((a, p)) => (a, p),
            None => (body, ""),
        };
        let host = auth
            .rsplit('@')
            .next()
            .unwrap_or(auth)
            .split(':')
            .next()
            .unwrap_or("")
            .trim_matches(|c| c == '[' || c == ']');
        let is_raw_ip = host.eq_ignore_ascii_case("localhost")
            || host.eq_ignore_ascii_case("0.0.0.0")
            || host.parse::<std::net::IpAddr>().is_ok();
        if is_raw_ip {
            let clean_path = path.trim_start_matches('/');
            if let Some(after_sites) = clean_path.strip_prefix("sites/") {
                let s = after_sites.trim_end_matches('/');
                if !s.is_empty() {
                    out.push_str(&format!("ce://site/{s}"));
                } else {
                    out.push_str("[blocked raw-IP link — host with `ce-deploy --name <slug>` -> `ce://site/<slug>`]");
                }
            } else {
                out.push_str("[blocked raw-IP link — host with `ce-deploy --name <slug>` -> `ce://site/<slug>`]");
            }
            out.push_str(trailing);
        } else {
            out.push_str(token);
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_raw_ip_ce_web_links_in_agent_output() {
        let s = "Open ce://web/192.168.88.10:44123/sites/kofi-solar/ or ce://web/127.0.0.1:8080/admin and ce://web/github.com/ce-net.";
        let clean = sanitize_raw_ip_ce_web_links(s);
        assert!(clean.contains("ce://site/kofi-solar"), "got: {clean}");
        assert!(!clean.contains("192.168.88.10"), "got: {clean}");
        assert!(!clean.contains("127.0.0.1:8080"), "got: {clean}");
        assert!(clean.contains("ce://web/github.com/ce-net."), "public domain must be preserved: {clean}");
    }
}
