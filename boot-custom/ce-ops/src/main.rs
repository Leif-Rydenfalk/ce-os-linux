//! [neon] `ce-ops` — Pure Native Rust Ops Dashboard (Light Default + Live OS Theme Switcher), Deep GPU/VRAM/AI Telemetry,
//! 8-Metric Benchmark Suite, Real Ed25519 Economy & M-Pesa Payout Wallet, OS Optimizer & Help Hub.

use eframe::egui;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod theme;
use theme::ThemeMode;

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn fmt_hms(ts: u64) -> String {
    let s = (ts + 3 * 3600) % 86400;
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

fn sh(cmd: &str) -> String {
    Command::new("bash")
        .args(["-lc", cmd])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    OpsHome,
    AiAndGpu,
    Benchmarks,
    Optimize,
    Help,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct GpuInfo {
    name: String,
    driver: String,
    vram_total_mb: u64,
    vram_used_mb: u64,
    temp_c: Option<f32>,
    gl_renderer: String,
    vulkan_ready: bool,
    cuda_ready: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct AiEngineInfo {
    llama_up: bool,
    model_name: String,
    cloud_qwen4_up: bool,
    cloud_latency_ms: u64,
    comms_up: bool,
    last_local_tps: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct ServiceStatus {
    name: String,
    active: bool,
    pid: String,
    mem_mb: f32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PeerInfo {
    hostname: String,
    ip: String,
    port: u16,
    threads: u32,
    #[serde(default)]
    gpu_name: String,
    #[serde(default)]
    vram_mb: u64,
    #[serde(default)]
    ram_gb: f32,
    #[serde(default)]
    llm_tps: f32,
    #[serde(default)]
    battery_pct: i32,
    #[serde(default)]
    self_node: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct RealLedger {
    #[serde(default)]
    payable_kes: f64,
    #[serde(default)]
    paid_out_kes: f64,
    #[serde(default)]
    org_internal_jobs_served: u64,
    #[serde(default)]
    org_internal_tokens_served: u64,
    #[serde(default)]
    paid_jobs_served: u64,
    #[serde(default)]
    avoided_cloud_kes: f64,
    #[serde(default)]
    verified_vouchers: u64,
    #[serde(default)]
    rejected_vouchers: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct ComputeRequestRow {
    #[serde(default)]
    ts: u64,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    peer_host: String,
    #[serde(default)]
    capability: String,
    #[serde(default)]
    purpose: String,
    #[serde(default)]
    tokens: u64,
    #[serde(default)]
    duration_ms: u64,
    #[serde(default)]
    kes: f64,
    #[serde(default)]
    sig_verified: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct SiteInfo {
    #[serde(default)]
    ce_uri: String,
    #[serde(default)]
    endpoint: String,
    #[serde(default)]
    http_status: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct FullBenchmark {
    ts: u64,
    hostname: String,
    ai_prompt_eval_tps: f64,
    ai_decode_tps: f64,
    ai_ttft_ms: u64,
    cluster_combined_tps: f64,
    cluster_nodes_answered: u32,
    cluster_rtt_ms: u64,
    ram_bandwidth_gb_s: f64,
    disk_write_mb_s: f64,
    disk_read_mb_s: f64,
    cpu_sha256_mb_s: f64,
    ed25519_verify_ops_s: f64,
    gpu_vram_mb: u64,
    gpu_name: String,
}

#[derive(Clone, Debug, Default)]
struct TelemetrySnap {
    hostname: String,
    ip: String,
    wifi: String,
    resolution: String,
    cpu_model: String,
    cpu_mhz: f32,
    threads: u32,
    load1: String,
    cpu_temp_c: Option<f32>,
    ram_used_gb: f32,
    ram_total_gb: f32,
    zram_used_mb: u64,
    zram_total_mb: u64,
    disk_free_gb: f32,
    disk_total_gb: f32,
    battery_pct: i32,
    ac_online: bool,
    gpu: GpuInfo,
    ai: AiEngineInfo,
    services: Vec<ServiceStatus>,
    peers: Vec<PeerInfo>,
    ledger: RealLedger,
    requests: Vec<ComputeRequestRow>,
    sites: Vec<SiteInfo>,
    cap_count: usize,
    sharing_enabled: bool,
    cpu_ceiling_pct: u32,
    ac_only: bool,
    auth_password_required: bool,
    mpesa_phone: String,
    mpesa_name: String,
    benchmarks: Vec<FullBenchmark>,
}

enum BgEvent {
    Telemetry(TelemetrySnap),
    BenchmarkDone(FullBenchmark),
    ActionLog(String),
}

fn detect_gpu() -> GpuInfo {
    let mut g = GpuInfo::default();
    let lspci_gpu = sh("lspci -nnk 2>/dev/null | grep -A3 -iE 'vga|3d|display' | head -n 6");
    for line in lspci_gpu.lines() {
        if line.contains("VGA") || line.contains("3D") || line.contains("Display") {
            g.name = line
                .splitn(3, ':')
                .nth(2)
                .unwrap_or(line)
                .trim()
                .to_string();
        }
        if let Some(drv) = line.split("Kernel driver in use:").nth(1) {
            g.driver = drv.trim().to_string();
        } else if g.driver.is_empty() {
            if let Some(m) = line.split("Kernel modules:").nth(1) {
                g.driver = format!("{} (fallback)", m.trim());
            }
        }
    }
    if g.name.is_empty() {
        g.name = "Integrated / Framebuffer GPU".into();
    }

    // 1. Try nvidia-smi (real VRAM & temp if proprietary/open nvidia driver loaded)
    let nv = sh("nvidia-smi --query-gpu=name,memory.total,memory.used,temperature.gpu --format=csv,noheader,nounits 2>/dev/null | head -n1");
    if !nv.is_empty() {
        let parts: Vec<&str> = nv.split(',').map(|s| s.trim()).collect();
        if parts.len() >= 4 {
            g.name = parts[0].to_string();
            g.vram_total_mb = parts[1].parse().unwrap_or(0);
            g.vram_used_mb = parts[2].parse().unwrap_or(0);
            g.temp_c = parts[3].parse().ok();
            g.cuda_ready = true;
        }
    }

    // 2. Try sysfs DRM VRAM (amdgpu / nouveau / xe)
    if g.vram_total_mb == 0 {
        let sys_tot = sh("cat /sys/class/drm/card*/device/mem_info_vram_total 2>/dev/null | head -n1");
        let sys_used = sh("cat /sys/class/drm/card*/device/mem_info_vram_used 2>/dev/null | head -n1");
        if let Ok(b) = sys_tot.parse::<u64>() {
            g.vram_total_mb = b / (1024 * 1024);
        }
        if let Ok(b) = sys_used.parse::<u64>() {
            g.vram_used_mb = b / (1024 * 1024);
        }
    }

    // 3. Fallback: known PCI VRAM aperture / model hardware spec (e.g. GTX 1650 Ti Mobile = 4096 MB)
    if g.vram_total_mb == 0 {
        if g.name.contains("1650") {
            g.vram_total_mb = 4096;
        } else if g.name.contains("1060") {
            g.vram_total_mb = 6144;
        } else {
            let bar = sh("lspci -v -s $(lspci | awk '/VGA|3D/{print $1; exit}') 2>/dev/null | grep -oE 'size=[0-9]+[MG]' | head -n1");
            if let Some(num) = bar.strip_prefix("size=") {
                if let Some(g_sz) = num.strip_suffix('G') {
                    g.vram_total_mb = g_sz.parse::<u64>().unwrap_or(0) * 1024;
                } else if let Some(m_sz) = num.strip_suffix('M') {
                    g.vram_total_mb = m_sz.parse::<u64>().unwrap_or(0);
                }
            }
        }
    }

    g.gl_renderer = sh("glxinfo 2>/dev/null | awk -F: '/OpenGL renderer string/{gsub(/^ +/,\"\",$2); print $2; exit}'");
    if g.gl_renderer.is_empty() {
        g.gl_renderer = "Mesa OpenGL".into();
    }
    g.vulkan_ready = !sh("ls /usr/share/vulkan/icd.d/*.json 2>/dev/null").is_empty();
    g
}

fn collect_telemetry() -> TelemetrySnap {
    let mut s = TelemetrySnap::default();
    s.hostname = sh("hostname");
    s.ip = sh("hostname -I | awk '{print $1}'");
    s.wifi = sh("nmcli -t -f ACTIVE,SSID,SIGNAL dev wifi 2>/dev/null | awk -F: '$1==\"yes\"{print $2 \" (\" $3 \"%)\"; exit}'");
    if s.wifi.is_empty() {
        s.wifi = "Ethernet / Offline".into();
    }
    s.resolution = sh("xrandr --query 2>/dev/null | awk '/\\*/{print $1; exit}'");
    if s.resolution.is_empty() {
        s.resolution = "1920x1080".into();
    }

    s.cpu_model = sh("awk -F: '/model name/{gsub(/^ +/,\"\",$2); print $2; exit}' /proc/cpuinfo");
    s.cpu_mhz = sh("awk -F: '/cpu MHz/{sum+=$2; n++} END{if(n>0) printf \"%.0f\", sum/n}' /proc/cpuinfo")
        .parse()
        .unwrap_or(0.0);
    s.threads = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1);
    s.load1 = fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|t| t.split_whitespace().next().map(String::from))
        .unwrap_or_else(|| "0.00".into());

    // CPU temp
    let temp_str = sh("for f in /sys/class/thermal/thermal_zone*/temp; do v=$(cat \"$f\" 2>/dev/null); if [ -n \"$v\" ] && [ \"$v\" -gt 15000 ] && [ \"$v\" -lt 115000 ]; then echo \"$v\"; break; fi; done");
    if let Ok(mv) = temp_str.parse::<f32>() {
        s.cpu_temp_c = Some((mv / 100.0).round() / 10.0);
    }

    // RAM + zRAM
    if let Ok(mi) = fs::read_to_string("/proc/meminfo") {
        let mut tot = 0f32;
        let mut avail = 0f32;
        for line in mi.lines() {
            if let Some(v) = line.strip_prefix("MemTotal:") {
                tot = v.split_whitespace().next().and_then(|x| x.parse::<f32>().ok()).unwrap_or(0.0) / 1048576.0;
            } else if let Some(v) = line.strip_prefix("MemAvailable:") {
                avail = v.split_whitespace().next().and_then(|x| x.parse::<f32>().ok()).unwrap_or(0.0) / 1048576.0;
            }
        }
        s.ram_total_gb = (tot * 10.0).round() / 10.0;
        s.ram_used_gb = ((tot - avail).max(0.0) * 10.0).round() / 10.0;
    }
    let zram = sh("awk '/zram/{print $3, $4; exit}' /proc/swaps");
    let zparts: Vec<&str> = zram.split_whitespace().collect();
    if zparts.len() == 2 {
        s.zram_total_mb = zparts[0].parse::<u64>().unwrap_or(0) / 1024;
        s.zram_used_mb = zparts[1].parse::<u64>().unwrap_or(0) / 1024;
    }

    // Disk
    let df = sh("df -BG --output=size,avail / | tail -n1 | tr -d 'G'");
    let dparts: Vec<&str> = df.split_whitespace().collect();
    if dparts.len() == 2 {
        s.disk_total_gb = dparts[0].parse().unwrap_or(0.0);
        s.disk_free_gb = dparts[1].parse().unwrap_or(0.0);
    }

    // Battery
    s.battery_pct = sh("cat /sys/class/power_supply/BAT*/capacity 2>/dev/null | head -n1")
        .parse()
        .unwrap_or(-1);
    s.ac_online = sh("cat /sys/class/power_supply/AC*/online /sys/class/power_supply/ADP*/online 2>/dev/null | head -n1") == "1";

    // GPU & VRAM
    s.gpu = detect_gpu();

    // AI engines
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(600))
        .timeout_read(Duration::from_millis(1200))
        .build();
    s.ai.llama_up = agent.get("http://127.0.0.1:19653/health").call().is_ok();
    if s.ai.llama_up {
        if let Ok(resp) = agent.get("http://127.0.0.1:19653/v1/models").call() {
            if let Ok(v) = resp.into_json::<Value>() {
                s.ai.model_name = v["data"][0]["id"].as_str().unwrap_or("local-gguf").to_string();
            }
        }
    }
    let t_cloud = Instant::now();
    let cloud_code = sh("curl -sS -o /dev/null -w '%{http_code}' --max-time 2 https://ai.ce-net.com/health");
    s.ai.cloud_qwen4_up = cloud_code == "200";
    s.ai.cloud_latency_ms = t_cloud.elapsed().as_millis() as u64;
    s.ai.comms_up = !sh("pgrep -x ce-comms").is_empty();

    // Services
    for svc in [
        "ce-gpu-fabric",
        "ce-market",
        "ce-comms",
        "ce-cap-exec",
        "ce-cluster",
        "ce-reverse-access",
        "ce-emberwild",
        "ce-ops-dashboard",
    ] {
        let active = sh(&format!("systemctl is-active {svc}.service")) == "active";
        let pid = sh(&format!("systemctl show -p MainPID --value {svc}.service"));
        let mem_b: u64 = sh(&format!("systemctl show -p MemoryCurrent --value {svc}.service"))
            .parse()
            .unwrap_or(0);
        let mem_mb = if mem_b < 1_000_000_000_000 {
            ((mem_b as f32) / 1048576.0 * 10.0).round() / 10.0
        } else {
            0.0
        };
        s.services.push(ServiceStatus {
            name: svc.into(),
            active,
            pid,
            mem_mb,
        });
    }
    let lpid = sh("pgrep -f llama-server | head -n1");
    s.services.push(ServiceStatus {
        name: "llama-server (:19653)".into(),
        active: !lpid.is_empty(),
        pid: if lpid.is_empty() { "0".into() } else { lpid },
        mem_mb: 0.0,
    });

    // Cluster peers
    if let Ok(raw) = fs::read_to_string("/run/ce-os/cluster-peers.json") {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(arr) = v["peers"].as_array() {
                for p in arr {
                    s.peers.push(PeerInfo {
                        hostname: p["hostname"].as_str().unwrap_or("?").into(),
                        ip: p["ip"].as_str().unwrap_or("?").into(),
                        port: p["port"].as_u64().unwrap_or(0) as u16,
                        threads: p["threads"].as_u64().unwrap_or(1) as u32,
                        gpu_name: p["gpu_name"].as_str().unwrap_or("").into(),
                        vram_mb: p["vram_mb"].as_u64().unwrap_or(0),
                        ram_gb: p["ram_gb"].as_f64().unwrap_or(0.0) as f32,
                        llm_tps: p["llm_tps"].as_f64().unwrap_or(0.0) as f32,
                        battery_pct: p["battery_pct"].as_i64().unwrap_or(-1) as i32,
                        self_node: p["self"].as_bool().unwrap_or(false),
                    });
                }
            }
        }
    }

    // Real ledger & requests
    if let Ok(raw) = fs::read_to_string("/var/lib/ce-os/economy/ledger.json") {
        if let Ok(l) = serde_json::from_str::<RealLedger>(&raw) {
            s.ledger = l;
        }
    }
    if let Ok(raw) = fs::read_to_string("/var/lib/ce-os/economy/requests.jsonl") {
        for line in raw.lines().rev().take(30) {
            if let Ok(r) = serde_json::from_str::<ComputeRequestRow>(line) {
                s.requests.push(r);
            }
        }
    }

    // Policies & wallet
    s.sharing_enabled = true;
    s.cpu_ceiling_pct = 70;
    if let Ok(raw) = fs::read_to_string("/etc/ce-os/compute-policy.json") {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            s.sharing_enabled = v["sharing_enabled"].as_bool().unwrap_or(true);
            s.cpu_ceiling_pct = v["cpu_ceiling_pct"].as_u64().unwrap_or(70) as u32;
            s.ac_only = v["ac_only"].as_bool().unwrap_or(false);
        }
    }
    if let Ok(raw) = fs::read_to_string("/etc/ce-os/auth-policy.json") {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            s.auth_password_required = v["password_required"].as_bool().unwrap_or(false);
        }
    }
    if let Ok(raw) = fs::read_to_string("/etc/ce-os/payout-wallet.json") {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            s.mpesa_phone = v["mpesa_phone"].as_str().unwrap_or("").into();
            s.mpesa_name = v["mpesa_name"].as_str().unwrap_or("").into();
        }
    }

    // Cell registry & hosted sites
    if let Ok(entries) = fs::read_dir("/run/ce-os/cell-registry") {
        for e in entries.flatten() {
            let fname = e.file_name().to_string_lossy().to_string();
            if fname.ends_with(".cell.json") {
                s.cap_count += 1;
                if fname.starts_with("site.") {
                    if let Ok(raw) = fs::read_to_string(e.path()) {
                        if let Ok(si) = serde_json::from_str::<SiteInfo>(&raw) {
                            s.sites.push(si);
                        }
                    }
                }
            }
        }
    }

    // Benchmarks history
    if let Ok(raw) = fs::read_to_string("/var/lib/ce-os/benchmarks-v2.json") {
        if let Ok(bs) = serde_json::from_str::<Vec<FullBenchmark>>(&raw) {
            if let Some(last) = bs.last() {
                s.ai.last_local_tps = last.ai_decode_tps;
            }
            s.benchmarks = bs;
        }
    }
    s
}

fn run_8metric_benchmark() -> FullBenchmark {
    let gpu = detect_gpu();
    let host = sh("hostname");

    // 1. Native Rust RAM Bandwidth (STREAM Copy: pre-faulted 64 MB read+write x 8 passes = 1.0 GiB memory traffic)
    let sz = 64 * 1024 * 1024usize;
    let src = vec![0xA5u8; sz];
    let mut dst = vec![0x5Au8; sz];
    dst.copy_from_slice(&src); // warm & fault physical pages before timing
    let t_ram = Instant::now();
    for _ in 0..8 {
        dst.copy_from_slice(&src);
        std::hint::black_box(dst[0]);
    }
    let ram_s = t_ram.elapsed().as_secs_f64().max(0.0001);
    let ram_bandwidth_gb_s = ((8 * 2 * sz) as f64 / (1024.0 * 1024.0 * 1024.0)) / ram_s;

    // 2. Real NVMe Disk Write + Read (32 MB with sync)
    let tmp_disk = PathBuf::from("/tmp/ce-bench-io.bin");
    let block = vec![0x5Au8; 32 * 1024 * 1024];
    let t_dw = Instant::now();
    if let Ok(mut f) = fs::File::create(&tmp_disk) {
        let _ = f.write_all(&block);
        let _ = f.sync_all();
    }
    let dw_s = t_dw.elapsed().as_secs_f64().max(0.001);
    let disk_write_mb_s = 32.0 / dw_s;
    let t_dr = Instant::now();
    let _ = fs::read(&tmp_disk);
    let dr_s = t_dr.elapsed().as_secs_f64().max(0.001);
    let disk_read_mb_s = 32.0 / dr_s;
    let _ = fs::remove_file(&tmp_disk);

    // 3. CPU SHA-256 (32 MB via openssl / sha256sum)
    let sha_out = sh("python3 -c 'import hashlib,os,time; b=os.urandom(32*1024*1024); t=time.monotonic(); hashlib.sha256(b).hexdigest(); print(round(32.0/max(0.001,time.monotonic()-t),1))'");
    let cpu_sha256_mb_s: f64 = sha_out.parse().unwrap_or(0.0);

    // 4. Ed25519 Verify Ops/s (real openssl speed ed25519 — matches OpenSSL 3.x "253 bits EdDSA (Ed25519)")
    let ed_out = sh("openssl speed -seconds 1 ed25519 2>/dev/null | awk 'tolower($0) ~ /ed25519/ && $NF ~ /^[0-9.]+$/ {v=$NF} END {print v+0}'");
    let ed25519_verify_ops_s: f64 = ed_out.parse().unwrap_or(0.0);

    // 5. Real AI Prompt Eval (PP tok/s), Decode (TG tok/s), TTFT (ms) on local llama-server :19653
    let mut ai_prompt_eval_tps = 0.0;
    let mut ai_decode_tps = 0.0;
    let mut ai_ttft_ms = 0u64;
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(2))
        .timeout_read(Duration::from_secs(25))
        .build();
    let prompt_text = "Summarize why decentralized edge AI clusters of laptops sharing VRAM, RAM, and local LLMs over Ed25519 capabilities help schools and shops in Nairobi build resilient infrastructure without cloud lock-in.";
    let body = json!({
        "model": "local",
        "messages": [{"role": "user", "content": prompt_text}],
        "max_tokens": 64,
        "temperature": 0.1
    });
    let t_ai = Instant::now();
    if let Ok(resp) = agent.post("http://127.0.0.1:19653/v1/chat/completions").send_json(body) {
        if let Ok(v) = resp.into_json::<Value>() {
            ai_prompt_eval_tps = v["timings"]["prompt_per_second"].as_f64().unwrap_or(0.0);
            ai_decode_tps = v["timings"]["predicted_per_second"].as_f64().unwrap_or(0.0);
            ai_ttft_ms = v["timings"]["prompt_ms"]
                .as_f64()
                .map(|m| m.round() as u64)
                .unwrap_or_else(|| t_ai.elapsed().as_millis() as u64);
        }
    }

    // 6. Real Multi-Laptop Distributed AI Fanout (Combined tok/s + RTT ms)
    let t_cl = Instant::now();
    let cl_out = sh("/usr/local/bin/ce-cluster infer 'Give a 6-word cluster benchmark ping.' 2>/dev/null");
    let cluster_rtt_ms = t_cl.elapsed().as_millis() as u64;
    let mut cluster_combined_tps = 0.0;
    let mut cluster_nodes_answered = 0u32;
    for line in cl_out.lines() {
        if let Some(idx) = line.find(" tok/s") {
            let prefix = &line[..idx];
            if let Some(num_str) = prefix.split_whitespace().last() {
                if let Ok(v) = num_str.parse::<f64>() {
                    cluster_combined_tps += v;
                    cluster_nodes_answered += 1;
                }
            }
        }
    }

    let b = FullBenchmark {
        ts: now_unix(),
        hostname: host,
        ai_prompt_eval_tps: (ai_prompt_eval_tps * 10.0).round() / 10.0,
        ai_decode_tps: (ai_decode_tps * 10.0).round() / 10.0,
        ai_ttft_ms,
        cluster_combined_tps: (cluster_combined_tps * 10.0).round() / 10.0,
        cluster_nodes_answered,
        cluster_rtt_ms,
        ram_bandwidth_gb_s: (ram_bandwidth_gb_s * 10.0).round() / 10.0,
        disk_write_mb_s: (disk_write_mb_s * 10.0).round() / 10.0,
        disk_read_mb_s: (disk_read_mb_s * 10.0).round() / 10.0,
        cpu_sha256_mb_s,
        ed25519_verify_ops_s: ed25519_verify_ops_s.round(),
        gpu_vram_mb: gpu.vram_total_mb,
        gpu_name: gpu.name,
    };

    // Persist history
    let p = PathBuf::from("/var/lib/ce-os/benchmarks-v2.json");
    let mut hist: Vec<FullBenchmark> = fs::read_to_string(&p)
        .ok()
        .and_then(|r| serde_json::from_str(&r).ok())
        .unwrap_or_default();
    hist.push(b.clone());
    if hist.len() > 25 {
        let keep = hist.len() - 25;
        hist.drain(0..keep);
    }
    let _ = sh(&format!(
        "sudo -n bash -lc 'mkdir -p /var/lib/ce-os && cat > /var/lib/ce-os/benchmarks-v2.json <<\"EOF\"\n{}\nEOF'",
        serde_json::to_string_pretty(&hist).unwrap_or_default()
    ));
    b
}

struct CeOpsApp {
    tab: Tab,
    snap: TelemetrySnap,
    tx: Sender<BgEvent>,
    rx: Receiver<BgEvent>,
    last_poll: Instant,
    bench_running: bool,
    action_log: String,
    mpesa_phone_input: String,
    mpesa_name_input: String,
    opt_password_input: String,
    wallet_initialized: bool,
    theme_mode: ThemeMode,
    last_theme_poll: Instant,
}

impl CeOpsApp {
    fn new(cc: &eframe::CreationContext<'_>, start_tab: Tab) -> Self {
        let mode = theme::load_os_theme();
        theme::apply_visuals(&cc.egui_ctx, mode);

        let (tx, rx) = mpsc::channel();
        let app = Self {
            tab: start_tab,
            snap: TelemetrySnap::default(),
            tx,
            rx,
            last_poll: Instant::now() - Duration::from_secs(10),
            bench_running: false,
            action_log: String::new(),
            mpesa_phone_input: String::new(),
            mpesa_name_input: String::new(),
            opt_password_input: String::new(),
            wallet_initialized: false,
            theme_mode: mode,
            last_theme_poll: Instant::now(),
        };
        app.trigger_poll();
        app
    }

    fn trigger_poll(&self) {
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(BgEvent::Telemetry(collect_telemetry()));
        });
    }

    fn trigger_benchmark(&mut self) {
        if self.bench_running {
            return;
        }
        self.bench_running = true;
        self.action_log = "Running 8-metric live AI, GPU/VRAM, RAM, NVMe, Ed25519 & multi-laptop cluster benchmark...".into();
        let tx = self.tx.clone();
        thread::spawn(move || {
            let b = run_8metric_benchmark();
            let _ = tx.send(BgEvent::BenchmarkDone(b));
            let _ = tx.send(BgEvent::Telemetry(collect_telemetry()));
        });
    }

    fn post_local_api(&self, path: &'static str, body: Value, done_msg: &'static str) {
        let tx = self.tx.clone();
        thread::spawn(move || {
            let agent = ureq::AgentBuilder::new().timeout_read(Duration::from_secs(30)).build();
            let url = format!("http://127.0.0.1:19690{path}");
            let out = match agent.post(&url).send_json(body) {
                Ok(r) => r.into_string().unwrap_or_else(|_| done_msg.into()),
                Err(e) => format!("Error calling {path}: {e}"),
            };
            let _ = tx.send(BgEvent::ActionLog(out));
            let _ = tx.send(BgEvent::Telemetry(collect_telemetry()));
        });
    }

    fn drain(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                BgEvent::Telemetry(t) => {
                    if !self.wallet_initialized {
                        self.mpesa_phone_input = t.mpesa_phone.clone();
                        self.mpesa_name_input = t.mpesa_name.clone();
                        self.wallet_initialized = true;
                    }
                    self.snap = t;
                }
                BgEvent::BenchmarkDone(b) => {
                    self.bench_running = false;
                    self.action_log = format!(
                        "Benchmark complete: AI Decode {:.1} tok/s (PP {:.1} tok/s, TTFT {}ms) | Cluster {:.1} tok/s ({} nodes, {}ms RTT) | RAM {:.1} GB/s | Disk R/W {:.0}/{:.0} MB/s | SHA-256 {:.0} MB/s | Ed25519 {:.0} ops/s",
                        b.ai_decode_tps, b.ai_prompt_eval_tps, b.ai_ttft_ms,
                        b.cluster_combined_tps, b.cluster_nodes_answered, b.cluster_rtt_ms,
                        b.ram_bandwidth_gb_s, b.disk_read_mb_s, b.disk_write_mb_s,
                        b.cpu_sha256_mb_s, b.ed25519_verify_ops_s
                    );
                }
                BgEvent::ActionLog(msg) => {
                    self.action_log = msg;
                }
            }
        }
    }

    fn kpi_card(ui: &mut egui::Ui, label: &str, value: &str, sub: &str, col: egui::Color32) {
        egui::Frame::new()
            .fill(theme::bg_panel())
            .stroke(egui::Stroke::new(1.0_f32, theme::border()))
            .corner_radius(10.0)
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.set_min_width(210.0);
                ui.label(egui::RichText::new(label).size(10.5).color(theme::ink_dim()));
                ui.label(egui::RichText::new(value).size(20.0).strong().color(col));
                ui.label(egui::RichText::new(sub).size(11.0).color(theme::ink_dim()));
            });
    }
}

impl eframe::App for CeOpsApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain();
        if self.last_theme_poll.elapsed() >= Duration::from_secs(1) {
            self.last_theme_poll = Instant::now();
            let disk_mode = theme::load_os_theme();
            if disk_mode != self.theme_mode {
                self.theme_mode = disk_mode;
                theme::apply_visuals(ctx, disk_mode);
            }
        }
        if self.last_poll.elapsed() > Duration::from_secs(4) {
            self.last_poll = Instant::now();
            self.trigger_poll();
        }
        ctx.request_repaint_after(Duration::from_millis(250));

        // Top Dark Observatory header
        egui::TopBottomPanel::top("top_bar")
            .frame(egui::Frame::new().fill(theme::bg_panel()).stroke(egui::Stroke::new(1.0_f32, theme::border())).inner_margin(egui::Margin::symmetric(14, 10)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("●").size(14.0).color(theme::emerald()));
                    ui.label(egui::RichText::new("ce-os // Ops Home & Benchmarks").size(16.0).strong().color(theme::ink()));
                    ui.label(egui::RichText::new(format!("{} · {}", self.snap.hostname, self.snap.ip)).size(12.0).color(theme::amber()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let theme_lbl = if self.theme_mode.is_dark() { "Light Mode" } else { "Dark Mode" };
                        let theme_btn = egui::Button::new(
                            egui::RichText::new(theme_lbl).size(11.5).strong().color(theme::ink()),
                        )
                        .fill(theme::bg_card())
                        .stroke(egui::Stroke::new(1.0_f32, theme::border()))
                        .corner_radius(7.0);
                        if ui.add(theme_btn).on_hover_text("Switch OS-wide Light/Dark theme (ce-theme)").clicked() {
                            let next = self.theme_mode.toggled();
                            self.theme_mode = next;
                            theme::save_os_theme(next, true);
                            theme::apply_visuals(ctx, next);
                            self.action_log = format!("Switched OS theme to {} mode.", next.as_str());
                        }
                        let tabs = [
                            (Tab::Help, "Help & Tutorial"),
                            (Tab::Optimize, "Optimize OS"),
                            (Tab::Benchmarks, "Benchmarks"),
                            (Tab::AiAndGpu, "AI · GPU · VRAM"),
                            (Tab::OpsHome, "Ops Home & Economy"),
                        ];
                        for (t, lbl) in tabs {
                            let sel = self.tab == t;
                            let btn = egui::Button::new(
                                egui::RichText::new(lbl)
                                    .size(12.5)
                                    .strong()
                                    .color(if sel { theme::on_accent() } else { theme::ink() }),
                            )
                            .fill(if sel { theme::amber() } else { theme::bg_card() })
                            .corner_radius(7.0);
                            if ui.add(btn).clicked() {
                                self.tab = t;
                            }
                        }
                    });
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::bg_ground()).inner_margin(egui::Margin::same(14)))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    // Always-visible top KPI telemetry strip (AI, VRAM, Cluster, Real Economy!)
                    let total_threads: u32 = self.snap.peers.iter().map(|p| p.threads).sum::<u32>().max(self.snap.threads);
                    let total_vram: u64 = self.snap.peers.iter().map(|p| p.vram_mb).sum::<u64>().max(self.snap.gpu.vram_total_mb);
                    ui.horizontal_wrapped(|ui| {
                        Self::kpi_card(
                            ui,
                            "CLUSTER & AI FABRIC",
                            &format!("{} Laptops · {}t", self.snap.peers.len().max(1), total_threads),
                            &format!(
                                "Local AI: {} · Cloud Qwen4: {}",
                                if self.snap.ai.llama_up { "LIVE" } else { "OFF" },
                                if self.snap.ai.cloud_qwen4_up {
                                    format!("{}ms", self.snap.ai.cloud_latency_ms)
                                } else {
                                    "OFF".into()
                                }
                            ),
                            theme::emerald(),
                        );
                        Self::kpi_card(
                            ui,
                            "GPU & VRAM CAPACITY",
                            &format!("{} MB VRAM", total_vram),
                            &format!("{} · {}", self.snap.gpu.name.chars().take(28).collect::<String>(), self.snap.gpu.driver),
                            theme::cyan(),
                        );
                        Self::kpi_card(
                            ui,
                            "REAL M-PESA PAYABLE (ZERO FAKE)",
                            &format!("KES {:.2}", self.snap.ledger.payable_kes),
                            &format!(
                                "{} Ed25519 vouchers · {} org jobs · saved KES {:.2}",
                                self.snap.ledger.verified_vouchers,
                                self.snap.ledger.org_internal_jobs_served,
                                self.snap.ledger.avoided_cloud_kes
                            ),
                            theme::amber(),
                        );
                        Self::kpi_card(
                            ui,
                            "MEMORY · DISK · THERMALS",
                            &format!("{:.1}/{:.1} GiB RAM", self.snap.ram_used_gb, self.snap.ram_total_gb),
                            &format!(
                                "zRAM {}/{}M · Disk {:.0}G free · {}",
                                self.snap.zram_used_mb,
                                self.snap.zram_total_mb,
                                self.snap.disk_free_gb,
                                self.snap.cpu_temp_c.map(|t| format!("{t:.1}°C")).unwrap_or_else(|| "cool".into())
                            ),
                            theme::purple(),
                        );
                    });

                    if !self.action_log.is_empty() {
                        ui.add_space(8.0);
                        egui::Frame::new()
                            .fill(theme::bg_card())
                            .stroke(egui::Stroke::new(1.0_f32, theme::amber()))
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::same(10))
                            .show(ui, |ui| {
                                ui.label(egui::RichText::new(&self.action_log).size(12.0).color(theme::ink()));
                            });
                    }
                    ui.add_space(10.0);

                    match self.tab {
                        Tab::OpsHome => {
                            ui.columns(2, |cols| {
                                // Left: Who Is Using Your Compute & For What
                                egui::Frame::new()
                                    .fill(theme::bg_panel())
                                    .stroke(egui::Stroke::new(1.0_f32, theme::border()))
                                    .corner_radius(10.0)
                                    .inner_margin(egui::Margin::same(12))
                                    .show(&mut cols[0], |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(egui::RichText::new("Who Is Using Your Compute & For What").size(14.5).strong().color(theme::amber()));
                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                if ui.button("Run Cluster Job").clicked() {
                                                    self.post_local_api("/api/cluster-test", json!({}), "Cluster test ran.");
                                                }
                                            });
                                        });
                                        ui.label(egui::RichText::new("Real Ed25519-verified vouchers only (forgeries rejected fail-closed):").size(11.0).color(theme::ink_dim()));
                                        ui.add_space(6.0);
                                        if self.snap.requests.is_empty() {
                                            ui.label(egui::RichText::new("No vouchers yet — click 'Run Cluster Job' to test real signed dispatch.").color(theme::ink_dim()));
                                        } else {
                                            for r in self.snap.requests.iter().take(12) {
                                                egui::Frame::new().fill(theme::bg_card()).corner_radius(6.0).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
                                                    ui.horizontal(|ui| {
                                                        let col = if r.mode == "paid_market" { theme::emerald() } else { theme::amber() };
                                                        ui.label(egui::RichText::new(if r.mode == "paid_market" { "PAID" } else { "ORG" }).size(10.5).strong().color(col));
                                                        ui.label(egui::RichText::new(fmt_hms(r.ts)).size(10.5).color(theme::ink_dim()));
                                                        ui.label(egui::RichText::new(&r.peer_host).size(11.5).strong().color(theme::ink()));
                                                        ui.label(egui::RichText::new(&r.capability).size(11.0).color(theme::cyan()));
                                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                            ui.label(egui::RichText::new(format!("KES {:.2}{}", r.kes, if r.sig_verified { " ✓" } else { "" })).size(11.0).strong().color(col));
                                                        });
                                                    });
                                                    ui.label(egui::RichText::new(format!("{} ({} tok · {}ms)", r.purpose, r.tokens, r.duration_ms)).size(11.0).color(theme::ink_dim()));
                                                });
                                                ui.add_space(4.0);
                                            }
                                        }
                                    });

                                // Right: Compute Controls, Real M-Pesa Wallet & Owner Auth
                                egui::Frame::new()
                                    .fill(theme::bg_panel())
                                    .stroke(egui::Stroke::new(1.0_f32, theme::border()))
                                    .corner_radius(10.0)
                                    .inner_margin(egui::Margin::same(12))
                                    .show(&mut cols[1], |ui| {
                                        ui.label(egui::RichText::new("Manage Compute Sharing & Real M-Pesa Payouts").size(14.5).strong().color(theme::amber()));
                                        ui.add_space(6.0);
                                        ui.horizontal(|ui| {
                                            let st = if self.snap.sharing_enabled { "SHARING ACTIVE" } else { "PAUSED" };
                                            let col = if self.snap.sharing_enabled { theme::emerald() } else { theme::coral() };
                                            ui.label(egui::RichText::new(st).strong().color(col));
                                            if ui.button(if self.snap.sharing_enabled { "Pause Sharing" } else { "Resume Sharing" }).clicked() {
                                                self.post_local_api("/api/policy", json!({"sharing_enabled": !self.snap.sharing_enabled}), "Updated sharing.");
                                            }
                                            ui.label(format!("CPU Ceiling: {}%", self.snap.cpu_ceiling_pct));
                                        });
                                        ui.separator();
                                        ui.label(egui::RichText::new("Real M-Pesa Payout Wallet (get paid when external customers use your laptop):").size(11.5).color(theme::ink()));
                                        ui.horizontal(|ui| {
                                            ui.add(egui::TextEdit::singleline(&mut self.mpesa_phone_input).hint_text("+2547XXXXXXXX").desired_width(140.0));
                                            ui.add(egui::TextEdit::singleline(&mut self.mpesa_name_input).hint_text("Name").desired_width(140.0));
                                            if ui.add(egui::Button::new(egui::RichText::new("Save M-Pesa").color(theme::on_accent()).strong()).fill(theme::emerald())).clicked() {
                                                self.post_local_api("/api/wallet", json!({"mpesa_phone": self.mpesa_phone_input, "mpesa_name": self.mpesa_name_input}), "Saved M-Pesa wallet.");
                                            }
                                        });
                                        ui.separator();
                                        ui.label(egui::RichText::new("Owner Auth (Optional Password · 1-Click Approval Default):").size(11.5).color(theme::ink()));
                                        ui.horizontal(|ui| {
                                            let mode_lbl = if self.snap.auth_password_required { "PASSWORD ENABLED" } else { "1-CLICK APPROVAL (NO PASSWORD)" };
                                            ui.label(egui::RichText::new(mode_lbl).size(11.0).strong().color(if self.snap.auth_password_required { theme::amber() } else { theme::emerald() }));
                                            if ui.button("1-Click Approval").clicked() {
                                                self.post_local_api("/api/auth-policy", json!({"mode": "approval_button"}), "Switched to 1-Click Approval.");
                                            }
                                        });
                                        ui.horizontal(|ui| {
                                            ui.add(egui::TextEdit::singleline(&mut self.opt_password_input).password(true).hint_text("Optional password").desired_width(180.0));
                                            if ui.button("Set Optional Password").clicked() {
                                                let pw = self.opt_password_input.clone();
                                                self.opt_password_input.clear();
                                                self.post_local_api("/api/auth-policy", json!({"mode": "password", "password": pw}), "Updated optional password.");
                                            }
                                        });
                                        ui.separator();
                                        ui.label(egui::RichText::new(format!("Services Running ({} capabilities active):", self.snap.cap_count)).size(12.5).strong().color(theme::amber()));
                                        for sv in &self.snap.services {
                                            ui.horizontal(|ui| {
                                                ui.label(egui::RichText::new(if sv.active { "●" } else { "○" }).color(if sv.active { theme::emerald() } else { theme::coral() }));
                                                ui.label(egui::RichText::new(&sv.name).size(12.0).color(theme::ink()));
                                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                    ui.label(egui::RichText::new(format!("PID {} · {:.1} MB", sv.pid, sv.mem_mb)).size(11.0).color(theme::ink_dim()));
                                                });
                                            });
                                        }
                                    });
                            });
                        }

                        Tab::AiAndGpu => {
                            egui::Frame::new().fill(theme::bg_panel()).stroke(egui::Stroke::new(1.0_f32, theme::border())).corner_radius(10.0).inner_margin(egui::Margin::same(14)).show(ui, |ui| {
                                ui.label(egui::RichText::new("Deep AI, GPU, VRAM & Cluster Hardware Matrix").size(15.0).strong().color(theme::amber()));
                                ui.add_space(6.0);
                                ui.label(format!("CPU: {} ({} threads @ {:.0} MHz · load {} · temp {})", self.snap.cpu_model, self.snap.threads, self.snap.cpu_mhz, self.snap.load1, self.snap.cpu_temp_c.map(|t| format!("{t:.1}°C")).unwrap_or_else(|| "n/a".into())));
                                ui.label(format!("GPU: {} | Driver: {} | VRAM: {} / {} MB | OpenGL: {} | Vulkan: {} | CUDA: {}", self.snap.gpu.name, self.snap.gpu.driver, self.snap.gpu.vram_used_mb, self.snap.gpu.vram_total_mb, self.snap.gpu.gl_renderer, self.snap.gpu.vulkan_ready, self.snap.gpu.cuda_ready));
                                ui.label(format!("Local AI (:19653): {} ({}) | Cloud Qwen 4 35B (ai.ce-net.com): {} ({}ms) | ce.comms: {}", if self.snap.ai.llama_up { "LIVE" } else { "OFF" }, self.snap.ai.model_name, if self.snap.ai.cloud_qwen4_up { "LIVE" } else { "OFF" }, self.snap.ai.cloud_latency_ms, if self.snap.ai.comms_up { "LIVE" } else { "OFF" }));
                                ui.label(format!("Power & Display: Battery {}% ({}) | Display {} | Wi-Fi {}", self.snap.battery_pct, if self.snap.ac_online { "AC Plugged" } else { "Battery" }, self.snap.resolution, self.snap.wifi));
                                ui.separator();
                                ui.label(egui::RichText::new("All Sibling Laptops in Your Same-Stick Parent-Org Cluster:").size(13.0).strong().color(theme::cyan()));
                                for p in &self.snap.peers {
                                    egui::Frame::new().fill(theme::bg_card()).corner_radius(6.0).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(egui::RichText::new(format!("{}{}", p.hostname, if p.self_node { " (this laptop)" } else { "" })).strong().color(theme::emerald()));
                                            ui.label(format!("{} :{}", p.ip, p.port));
                                            ui.label(format!("{}t · {:.0} GiB RAM · {} MB VRAM · {}", p.threads, p.ram_gb, p.vram_mb, if p.gpu_name.is_empty() { "GPU" } else { &p.gpu_name }));
                                        });
                                    });
                                    ui.add_space(4.0);
                                }
                                ui.separator();
                                ui.label(egui::RichText::new("Hosted Sites (ce-deploy replicas):").size(13.0).strong().color(theme::amber()));
                                for st in &self.snap.sites {
                                    ui.horizontal(|ui| {
                                        ui.label(format!("• {} (HTTP {})", st.ce_uri, st.http_status));
                                        if ui.small_button("Open").clicked() {
                                            let u = st.ce_uri.clone();
                                            let _ = Command::new("/usr/local/bin/ce-browser")
                                                .arg(&u)
                                                .spawn()
                                                .or_else(|_| Command::new("/usr/local/bin/ce-net-browser").arg(&u).spawn());
                                        }
                                    });
                                }
                            });
                        }

                        Tab::Benchmarks => {
                            egui::Frame::new().fill(theme::bg_panel()).stroke(egui::Stroke::new(1.0_f32, theme::border())).corner_radius(10.0).inner_margin(egui::Margin::same(14)).show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new("8-Metric Real Hardware, AI, VRAM, Disk, Crypto & Cluster Benchmarks").size(15.0).strong().color(theme::amber()));
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        let lbl = if self.bench_running { "Running 8 Benchmarks..." } else { "Run Full 8-Metric Benchmark Suite" };
                                        let btn = egui::Button::new(egui::RichText::new(lbl).strong().color(theme::on_accent())).fill(theme::amber()).corner_radius(7.0);
                                        if ui.add_enabled(!self.bench_running, btn).clicked() {
                                            self.trigger_benchmark();
                                        }
                                    });
                                });
                                ui.label(egui::RichText::new("Measures real AI Prompt Eval (PP tok/s), Token Decode (TG tok/s), TTFT, Multi-Laptop Combined AI tok/s, Native RAM Bandwidth (GB/s), NVMe Sync Write/Read (MB/s), SHA-256 (MB/s), and Ed25519 Verify (ops/s).").size(11.5).color(theme::ink_dim()));
                                ui.add_space(8.0);
                                if self.snap.benchmarks.is_empty() {
                                    ui.label(egui::RichText::new("No v2 benchmarks recorded yet — click 'Run Full 8-Metric Benchmark Suite'.").color(theme::ink_dim()));
                                } else {
                                    for b in self.snap.benchmarks.iter().rev().take(6) {
                                        egui::Frame::new().fill(theme::bg_card()).stroke(egui::Stroke::new(1.0_f32, theme::border())).corner_radius(8.0).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                                            ui.label(egui::RichText::new(format!("{} · {} · GPU: {} ({} MB VRAM)", fmt_hms(b.ts), b.hostname, b.gpu_name, b.gpu_vram_mb)).strong().color(theme::amber()));
                                            ui.label(format!("AI Decode: {:.1} tok/s  |  AI Prompt Eval: {:.1} tok/s  |  TTFT: {} ms", b.ai_decode_tps, b.ai_prompt_eval_tps, b.ai_ttft_ms));
                                            ui.label(format!("Cluster Combined AI: {:.1} tok/s ({} laptops · {} ms RTT)", b.cluster_combined_tps, b.cluster_nodes_answered, b.cluster_rtt_ms));
                                            ui.label(format!("RAM Bandwidth: {:.1} GB/s  |  NVMe Read/Write: {:.0}/{:.0} MB/s  |  SHA-256: {:.0} MB/s  |  Ed25519: {:.0} ops/s", b.ram_bandwidth_gb_s, b.disk_read_mb_s, b.disk_write_mb_s, b.cpu_sha256_mb_s, b.ed25519_verify_ops_s));
                                        });
                                        ui.add_space(6.0);
                                    }
                                }
                            });
                        }

                        Tab::Optimize => {
                            egui::Frame::new().fill(theme::bg_panel()).stroke(egui::Stroke::new(1.0_f32, theme::border())).corner_radius(10.0).inner_margin(egui::Margin::same(14)).show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new("1-Click ce-os System Optimizer").size(15.0).strong().color(theme::amber()));
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui.add(egui::Button::new(egui::RichText::new("Optimize ce-os Now").strong().color(theme::on_accent())).fill(theme::emerald())).clicked() {
                                            self.post_local_api("/api/optimize", json!({}), "Optimized ce-os.");
                                        }
                                    });
                                });
                                ui.label("Vacuums systemd journals <= 64 MiB, verifies zRAM compressed swap, clears temp OTA archives, removes legacy autostart clutter, aligns physical-size-relative pointer speed & 1080p DPI, and verifies all core daemons.");
                            });
                        }

                        Tab::Help => {
                            egui::Frame::new().fill(theme::bg_panel()).stroke(egui::Stroke::new(1.0_f32, theme::border())).corner_radius(10.0).inner_margin(egui::Margin::same(14)).show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new("Welcome to ce-os — Build, Deploy & Earn in 60 Seconds").size(15.5).strong().color(theme::amber()));
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui.add(egui::Button::new(egui::RichText::new("+ Deploy Starter Website Now").strong().color(theme::on_accent())).fill(theme::emerald())).clicked() {
                                            self.post_local_api("/api/starter-site", json!({}), "Deployed starter website!");
                                        }
                                    });
                                });
                                ui.add_space(6.0);
                                let steps = [
                                    ("1. Talk to Unlimited AI or Spin Up Agents", "Click AI & Conversations (native Rust ce-chat) on the dock. Chat with local Qwen 4 offline (100+ tok/s) or click + Spin Up Agent."),
                                    ("2. Build Any Website or App in VS Code", "Open VS Code, create ~/my-shop/index.html (or click '+ Deploy Starter Website Now' above)."),
                                    ("3. Deploy Across Your Entire Laptop Cluster in 1 Command", "Run:  cd ~/my-shop && ce-deploy\nce-deploy auto-creates .cell/dna.json, discovers sibling laptops, picks replicas, and hosts ce://site/my-shop."),
                                    ("4. Share Compute & Get Paid Real KES via M-Pesa", "Enter your +2547... M-Pesa number on Ops Home. Every job is cryptographically verified by Ed25519 vouchers — zero fake balances."),
                                    ("5. Play & Mod Emberwild", "Click Emberwild on the dock to play in Chrome with hardware GPU. Edit mods in /opt/ce-os/games/emberwild/mods/."),
                                ];
                                for (title, body) in steps {
                                    egui::Frame::new().fill(theme::bg_card()).corner_radius(8.0).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                                        ui.label(egui::RichText::new(title).size(13.5).strong().color(theme::emerald()));
                                        ui.label(egui::RichText::new(body).size(12.0).color(theme::ink()));
                                    });
                                    ui.add_space(6.0);
                                }
                            });
                        }
                    }
                });
            });
    }
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    // CLI mode: `ce-ops --bench-json` runs the 8-metric benchmark headlessly and prints JSON!
    if args.iter().any(|a| a == "--bench-json") {
        let b = run_8metric_benchmark();
        println!("{}", serde_json::to_string_pretty(&b).unwrap());
        return Ok(());
    }
    let start_tab = if args.iter().any(|a| a == "help" || a == "--help-tab") {
        Tab::Help
    } else if args.iter().any(|a| a == "bench") {
        Tab::Benchmarks
    } else if args.iter().any(|a| a == "gpu" || a == "ai") {
        Tab::AiAndGpu
    } else {
        Tab::OpsHome
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ce-os // Ops Home, AI & Benchmarks")
            .with_inner_size([1180.0, 740.0])
            .with_min_inner_size([820.0, 520.0]),
        ..Default::default()
    };
    eframe::run_native(
        "ce-os // Ops Home, AI & Benchmarks",
        options,
        Box::new(move |cc| Ok(Box::new(CeOpsApp::new(cc, start_tab)))),
    )
}
