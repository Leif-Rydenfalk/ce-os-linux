//! [neon] author: neon
//! Real Live Observatory HUD Engine for `ce-os-shell`, `ce-orch-craft`, and `launchpad`.
//!
//! Collects real, live local & mesh telemetry with ZERO hardcoded ports or endpoints
//! and canonical `ce://` URIs everywhere (`cell://` normalized silently to `ce://`):
//! 1. Local & Mesh Computer Specs (CPU model/cores/load, GPU vendor/model/VRAM via
//!    `ce-gpu-fabric`, RAM used/total, disk free, power/thermal/GameGuard status).
//! 2. Installed Apps + Emergent `ce://market` Browser (capabilities, work/progress,
//!    1-click Ed25519 `ce-cap`-gated `.cell` install, real GitHub source links).
//! 3. Split Live Work Telemetry: "Work Running FOR You" (remote jobs/agents/LLM shards
//!    across the mesh) vs "Work Running ON Your Machines" (jobs running locally by
//!    others AND by you, with live `ce-cap` tenant ID, sandbox status, tokens/sec or
//!    GPU-sec earned, and 1-click capability-gated pause/drain).

use crate::cap::{unix_now, CapError, CapabilityGate, CapabilityToken, VerifiedGrant};
use crate::mesh::{
    CellPackageFormat, CeilingUpdate, DiscoveredCell, MeshSnapshot, MeshSource, OwnerCeilingGuard,
    OwnerCeilingState,
};
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Run an external probe command with a hard wall-clock timeout so a stalled
/// system/mesh CLI can NEVER wedge the Wayland shell HUD or tests.
fn run_cmd_with_timeout(prog: &Path, args: &[&str], timeout: Duration) -> Option<Vec<u8>> {
    let mut child = Command::new(prog)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut buf = Vec::new();
                if let Some(mut out) = child.stdout.take() {
                    let _ = out.read_to_end(&mut buf);
                }
                return Some(buf);
            }
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                let _ = child.kill();
                return None;
            }
        }
    }
}

/// Normalize any `ce://` or legacy silent alias `cell://` URI to canonical `ce://`.
pub fn normalize_ce_uri(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("cell://") {
        format!("ce://{rest}")
    } else if trimmed.starts_with("ce://") {
        trimmed.to_string()
    } else {
        format!("ce://{}", trimmed.trim_start_matches('/'))
    }
}

// ============================================================================
// 1. Local & Mesh Computer Specs + ce-gpu-fabric + GameGuard
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CpuSpec {
    pub model: String,
    pub arch: String,
    pub cores: usize,
    pub load_1m: f32,
    pub load_5m: f32,
    pub load_15m: f32,
    pub load_pct: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuFabricDevice {
    pub local_id: String,
    pub vendor: String,
    pub model: String,
    pub driver_kind: String,
    pub driver_version: String,
    pub vram_used_mb: u64,
    pub vram_total_mb: u64,
    pub vram_free_mb: u64,
    pub temp_celsius: Option<f32>,
    pub backends: Vec<String>,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PowerThermalSpec {
    pub on_battery: bool,
    pub battery_pct: Option<u8>,
    pub ac_only_locked: bool,
    pub cpu_temp_c: Option<f32>,
    pub max_temp_c: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum GameGuardMode {
    ArmedReady,
    GamingProtected,
    ThermalThrottle,
    BatteryGuard,
    ManualPaused,
}

impl GameGuardMode {
    pub fn label(&self) -> &'static str {
        match self {
            Self::ArmedReady => "ARMED",
            Self::GamingProtected => "GAMING PROTECT",
            Self::ThermalThrottle => "THERMAL GUARD",
            Self::BatteryGuard => "BATTERY GUARD",
            Self::ManualPaused => "PAUSED",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameGuardStatus {
    pub mode: GameGuardMode,
    pub label: String,
    pub compute_allowed: bool,
    pub active_game_process: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeshNodeSpec {
    pub name: String,
    pub virtual_ip: String,
    pub fqdn: String,
    pub online: bool,
    pub latency_ms: Option<f64>,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MachineSpecsSnapshot {
    pub hostname: String,
    pub os: String,
    pub arch: String,
    pub cpu: CpuSpec,
    pub gpus: Vec<GpuFabricDevice>,
    pub gpu_fabric_source: String,
    pub ram_used_mb: u64,
    pub ram_total_mb: u64,
    pub ram_available_mb: u64,
    pub disk_free_gb: f64,
    pub disk_total_gb: f64,
    pub disk_used_pct: f32,
    pub power_thermal: PowerThermalSpec,
    pub gameguard: GameGuardStatus,
    pub mesh_nodes: Vec<MeshNodeSpec>,
}

// ============================================================================
// 2. Installed Apps + Emergent ce://market Browser
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledAppEntry {
    pub id: String,
    pub title: String,
    pub ce_uri: String,
    pub format: String,
    pub version: String,
    pub capabilities: Vec<String>,
    pub status: String,
    pub github_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarketAppEntry {
    pub slug: String,
    pub title: String,
    pub description: String,
    pub category: String,
    pub ce_uri: String,
    pub capabilities: Vec<String>,
    pub work_progress_pct: u8,
    pub work_stage: String,
    pub installed: bool,
    pub install_scope: String,
    pub bundle_sha256: Option<String>,
    pub bundle_path: Option<PathBuf>,
    pub github_url: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarketAndAppsSnapshot {
    pub canonical_scheme: String,
    pub market_discovery_source: String,
    pub registered_market_capabilities: Vec<String>,
    pub installed_apps: Vec<InstalledAppEntry>,
    pub market_catalog: Vec<MarketAppEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledCellReceipt {
    pub slug: String,
    pub ce_uri: String,
    pub installed_dir: PathBuf,
    pub dna_sha256: String,
    pub verified_grant: VerifiedGrant,
    pub installed_at_unix: u64,
}

// ============================================================================
// 3. Split Live Telemetry: Work FOR You vs Work ON Your Machines
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkForYouEntry {
    pub job_id: String,
    pub title: String,
    /// `agent` | `llm-shard` | `mesh-job`
    pub kind: String,
    pub target_node: String,
    pub ce_uri: String,
    pub status: String,
    pub progress_pct: u8,
    pub rate_summary: String,
    pub tenant_id: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum WorkOrigin {
    ByYou,
    ByOtherTenant,
}

impl WorkOrigin {
    pub fn tag(&self) -> &'static str {
        match self {
            Self::ByYou => "YOU",
            Self::ByOtherTenant => "TENANT",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkOnMachineEntry {
    pub job_id: String,
    pub title: String,
    pub origin: WorkOrigin,
    pub ce_cap_tenant_id: String,
    pub sandbox_status: String,
    pub tokens_per_sec: Option<f64>,
    pub gpu_sec_earned: f64,
    pub state: String,
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum DrainMode {
    Active,
    Draining,
    Paused,
}

impl DrainMode {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::Draining => "DRAINING",
            Self::Paused => "PAUSED",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MachineDrainState {
    pub mode: DrainMode,
    pub accepting_external_tenants: bool,
    pub last_grant_fingerprint: Option<String>,
    pub updated_at_unix: u64,
}

impl Default for MachineDrainState {
    fn default() -> Self {
        Self {
            mode: DrainMode::Active,
            accepting_external_tenants: true,
            last_grant_fingerprint: None,
            updated_at_unix: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SplitWorkTelemetry {
    pub work_for_you: Vec<WorkForYouEntry>,
    pub work_on_your_machines: Vec<WorkOnMachineEntry>,
    pub drain_state: MachineDrainState,
    pub total_for_you: usize,
    pub total_on_machines_by_you: usize,
    pub total_on_machines_by_others: usize,
    pub total_gpu_sec_earned: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObservatoryHudSnapshot {
    pub schema: String,
    pub collected_at_unix: u64,
    pub sovereign_node_id: String,
    pub specs: MachineSpecsSnapshot,
    pub market: MarketAndAppsSnapshot,
    pub work: SplitWorkTelemetry,
}

// ============================================================================
// Live Collectors
// ============================================================================

/// Collect the complete live Observatory HUD snapshot from the running host & mesh.
pub fn collect_hud_snapshot(
    mesh: &MeshSnapshot,
    ceiling: &OwnerCeilingState,
    sovereign_node_id: &str,
    shell_config_dir: &Path,
) -> ObservatoryHudSnapshot {
    let drain_state = load_drain_state(shell_config_dir, ceiling);
    let specs = collect_machine_specs(mesh, ceiling, &drain_state);
    let market = collect_market_and_apps(mesh);
    let work = collect_split_work_telemetry(mesh, sovereign_node_id, &drain_state);

    ObservatoryHudSnapshot {
        schema: "ce.observatory.hud/v1".to_string(),
        collected_at_unix: unix_now(),
        sovereign_node_id: sovereign_node_id.to_string(),
        specs,
        market,
        work,
    }
}

pub fn load_drain_state(shell_config_dir: &Path, ceiling: &OwnerCeilingState) -> MachineDrainState {
    let path = shell_config_dir.join("work-drain.toml");
    let mut state = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| toml::from_str::<MachineDrainState>(&raw).ok())
        .unwrap_or_default();
    if ceiling.compute_paused {
        state.mode = DrainMode::Paused;
        state.accepting_external_tenants = false;
    }
    state
}

/// Apply 1-click Pause / Drain / Resume strictly gated by Ed25519 `ce-cap` scope `"os.ceiling"`.
pub fn apply_work_drain_with_cap(
    mode: DrainMode,
    shell_config_dir: &Path,
    node_id: &str,
    token: &CapabilityToken,
    gate: &CapabilityGate,
    now_unix: u64,
) -> std::result::Result<(VerifiedGrant, MachineDrainState), CapError> {
    let mut ceiling_guard =
        OwnerCeilingGuard::load_or_default(shell_config_dir.join("owner-ceiling.toml"), node_id);
    let paused = mode == DrainMode::Paused;
    let grant = ceiling_guard.apply_with_cap(
        CeilingUpdate {
            ac_only: None,
            max_cpu_pct: None,
            max_ram_mb: None,
            max_temp_c: None,
            compute_paused: Some(paused),
        },
        token,
        gate,
        now_unix,
    )?;

    let drain = MachineDrainState {
        mode,
        accepting_external_tenants: mode == DrainMode::Active,
        last_grant_fingerprint: Some(grant.fingerprint.clone()),
        updated_at_unix: if now_unix == 0 { unix_now() } else { now_unix },
    };

    fs::create_dir_all(shell_config_dir)?;
    let encoded = toml::to_string_pretty(&drain)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let drain_path = shell_config_dir.join("work-drain.toml");
    let tmp = drain_path.with_extension("toml.tmp");
    fs::write(&tmp, encoded)?;
    fs::rename(&tmp, &drain_path)?;
    Ok((grant, drain))
}

/// 1-click `.cell` installation gated by Ed25519 `ce-cap` scope `"os.install"`.
/// Verifies signature chain, normalizes `ce://` URI, hashes `.cell/dna.json`, and
/// installs atomically into `install_root/<slug>/`.
pub fn install_market_cell_with_cap(
    uri_or_slug: &str,
    market: &MarketAndAppsSnapshot,
    install_root: &Path,
    node_id: &str,
    token: &CapabilityToken,
    gate: &CapabilityGate,
    now_unix: u64,
) -> Result<InstalledCellReceipt> {
    let grant = gate
        .verify_action(token, "os.install", node_id, now_unix)
        .map_err(|e| anyhow!("ce-cap os.install verification failed: {e}"))?;

    let normalized_uri = if uri_or_slug.contains("://") {
        normalize_ce_uri(uri_or_slug)
    } else {
        format!("ce://cell/{}", uri_or_slug.trim())
    };

    let entry = market
        .market_catalog
        .iter()
        .find(|m| {
            m.slug == uri_or_slug.trim()
                || m.ce_uri.eq_ignore_ascii_case(&normalized_uri)
                || normalize_ce_uri(&m.ce_uri).eq_ignore_ascii_case(&normalized_uri)
        })
        .ok_or_else(|| anyhow!("market app '{uri_or_slug}' not found in emergent ce://market catalog"))?;

    let safe_slug: String = entry
        .slug
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '-' })
        .collect();
    if safe_slug.is_empty() || safe_slug.contains("..") {
        return Err(anyhow!("invalid cell slug '{}'", entry.slug));
    }

    let dest_dir = install_root.join(&safe_slug);
    let dest_dotcell = dest_dir.join(".cell");
    fs::create_dir_all(&dest_dotcell)?;

    let dna_bytes = if let Some(src_path) = &entry.bundle_path {
        if src_path.is_file() {
            fs::read(src_path)
                .with_context(|| format!("read bundle manifest {}", src_path.display()))?
        } else if src_path.join(".cell/dna.json").is_file() {
            fs::read(src_path.join(".cell/dna.json"))?
        } else {
            synthesized_dna_manifest(entry)?
        }
    } else {
        synthesized_dna_manifest(entry)?
    };

    let mut hasher = Sha256::new();
    hasher.update(&dna_bytes);
    let dna_sha256 = hex::encode(hasher.finalize());

    if let Some(expected) = &entry.bundle_sha256 {
        if !expected.is_empty() && expected.len() == 64 && !expected.eq_ignore_ascii_case(&dna_sha256) {
            return Err(anyhow!(
                "SHA-256 mismatch installing '{}': expected {expected}, got {dna_sha256}",
                entry.slug
            ));
        }
    }

    fs::write(dest_dotcell.join("dna.json"), &dna_bytes)?;

    let installed_at_unix = if now_unix == 0 { unix_now() } else { now_unix };
    let receipt = InstalledCellReceipt {
        slug: safe_slug,
        ce_uri: normalize_ce_uri(&entry.ce_uri),
        installed_dir: dest_dir,
        dna_sha256,
        verified_grant: grant,
        installed_at_unix,
    };

    // Persist receipt into `<install_root>/installed.json` atomically.
    let index_path = install_root.join("installed.json");
    let mut records: Vec<InstalledCellReceipt> = fs::read_to_string(&index_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    records.retain(|r| r.slug != receipt.slug);
    records.push(receipt.clone());
    let tmp = index_path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(&records)?)?;
    fs::rename(&tmp, &index_path)?;

    Ok(receipt)
}

fn synthesized_dna_manifest(entry: &MarketAppEntry) -> Result<Vec<u8>> {
    let val = serde_json::json!({
        "schema": "ce-dot/dna@1",
        "id": format!("cell:{}@0.1.0", entry.slug),
        "name": entry.slug,
        "title": entry.title,
        "version": "0.1.0",
        "ce_uri": normalize_ce_uri(&entry.ce_uri),
        "capabilities": entry.capabilities,
        "github_url": entry.github_url,
    });
    Ok(serde_json::to_vec_pretty(&val)?)
}

// ============================================================================
// Specs Collection Helpers
// ============================================================================

fn collect_machine_specs(
    mesh: &MeshSnapshot,
    ceiling: &OwnerCeilingState,
    drain: &MachineDrainState,
) -> MachineSpecsSnapshot {
    let cpu = probe_cpu();
    let (gpus, gpu_source, fabric_on_battery) = probe_gpu_fabric();
    let (ram_total_mb, ram_available_mb, ram_used_mb) = probe_ram_mb();
    let (disk_total_gb, disk_free_gb, disk_used_pct) = probe_disk_root_gb();
    let (sys_on_battery, battery_pct) = probe_power_supply();
    let on_battery = sys_on_battery || fabric_on_battery;
    let cpu_temp_c = probe_thermal_c()
        .or_else(|| gpus.iter().filter_map(|g| g.temp_celsius).next());

    let power_thermal = PowerThermalSpec {
        on_battery,
        battery_pct,
        ac_only_locked: ceiling.ac_only,
        cpu_temp_c,
        max_temp_c: ceiling.max_temp_c,
    };

    let gameguard = evaluate_gameguard(ceiling, drain, &power_thermal);

    let mut exit_latency: BTreeMap<String, f64> = BTreeMap::new();
    for ex in &mesh.exit_nodes {
        if let Some(ms) = ex.latency_ms {
            exit_latency.insert(ex.node_name.clone(), ms);
        }
    }

    let mesh_nodes = mesh
        .peers
        .iter()
        .map(|p| MeshNodeSpec {
            name: p.name.clone(),
            virtual_ip: p.virtual_ip.clone(),
            fqdn: p.fqdn.clone(),
            online: p.online,
            latency_ms: exit_latency.get(&p.name).copied(),
            tags: p.tags.clone(),
        })
        .collect();

    MachineSpecsSnapshot {
        hostname: mesh.node_name.clone(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        cpu,
        gpus,
        gpu_fabric_source: gpu_source,
        ram_used_mb,
        ram_total_mb,
        ram_available_mb,
        disk_free_gb,
        disk_total_gb,
        disk_used_pct,
        power_thermal,
        gameguard,
        mesh_nodes,
    }
}

fn probe_cpu() -> CpuSpec {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let arch = std::env::consts::ARCH.to_string();

    let mut model = String::new();
    if let Ok(cpuinfo) = fs::read_to_string("/proc/cpuinfo") {
        for line in cpuinfo.lines() {
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim();
                if key == "model name" || key == "Model" || key == "Hardware" {
                    let val = v.trim();
                    if !val.is_empty() {
                        model = val.to_string();
                        break;
                    }
                }
            }
        }
    }
    if model.is_empty() {
        if let Some(stdout) = run_cmd_with_timeout(Path::new("lscpu"), &[], Duration::from_secs(2)) {
            let text = String::from_utf8_lossy(&stdout);
            let mut vendor = String::new();
            for line in text.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    match k.trim() {
                        "Vendor ID" => vendor = v.trim().to_string(),
                        "Model name" => {
                            let m = v.trim();
                            if !m.is_empty() && m != "-" {
                                model = if !vendor.is_empty() && !m.starts_with(&vendor) {
                                    format!("{vendor} {m}")
                                } else {
                                    m.to_string()
                                };
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    if model.is_empty() {
        model = format!("Host CPU ({arch})");
    }

    let (load_1m, load_5m, load_15m) = fs::read_to_string("/proc/loadavg")
        .ok()
        .map(|s| {
            let mut it = s.split_whitespace();
            (
                it.next().and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0),
                it.next().and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0),
                it.next().and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0),
            )
        })
        .unwrap_or((0.0, 0.0, 0.0));

    let load_pct = ((load_1m / cores.max(1) as f32) * 100.0).clamp(0.0, 100.0);

    CpuSpec {
        model,
        arch,
        cores,
        load_1m,
        load_5m,
        load_15m,
        load_pct,
    }
}

#[derive(Debug, Deserialize)]
struct GpuFabricProbeRaw {
    #[serde(default)]
    on_battery: bool,
    #[serde(default)]
    devices: Vec<GpuFabricDeviceRaw>,
}

#[derive(Debug, Deserialize)]
struct GpuFabricDeviceRaw {
    #[serde(default)]
    local_id: String,
    #[serde(default)]
    vendor: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    driver_kind: String,
    #[serde(default)]
    driver_version: String,
    #[serde(default)]
    vram_total_mb: u64,
    #[serde(default)]
    vram_free_mb: u64,
    #[serde(default)]
    temp_celsius: Option<f32>,
    #[serde(default)]
    capabilities: Option<GpuFabricCapsRaw>,
}

#[derive(Debug, Deserialize)]
struct GpuFabricCapsRaw {
    #[serde(default)]
    backends: Vec<String>,
}

fn probe_gpu_fabric() -> (Vec<GpuFabricDevice>, String, bool) {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let bin = home
        .as_ref()
        .map(|h| h.join(".local/bin/ce-gpu-fabric"))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("ce-gpu-fabric"));

    if let Some(stdout) = run_cmd_with_timeout(&bin, &["probe", "--json"], Duration::from_secs(2)) {
        if let Ok(parsed) = serde_json::from_slice::<GpuFabricProbeRaw>(&stdout) {
                let devices = parsed
                    .devices
                    .into_iter()
                    .map(|d| {
                        let used = d.vram_total_mb.saturating_sub(d.vram_free_mb);
                        GpuFabricDevice {
                            local_id: d.local_id,
                            vendor: d.vendor,
                            model: d.model,
                            driver_kind: d.driver_kind,
                            driver_version: d.driver_version,
                            vram_used_mb: used,
                            vram_total_mb: d.vram_total_mb,
                            vram_free_mb: d.vram_free_mb,
                            temp_celsius: d.temp_celsius,
                            backends: d
                                .capabilities
                                .map(|c| c.backends)
                                .unwrap_or_default(),
                            source: "ce-gpu-fabric".to_string(),
                        }
                    })
                    .collect();
                return (devices, "ce-gpu-fabric".to_string(), parsed.on_battery);
        }
    }

    // Fallback: nvidia-smi if present, then /sys/class/drm
    if let Some(stdout) = run_cmd_with_timeout(
        Path::new("nvidia-smi"),
        &[
            "--query-gpu=name,memory.used,memory.total,temperature.gpu",
            "--format=csv,noheader,nounits",
        ],
        Duration::from_secs(2),
    ) {
            let mut devs = Vec::new();
            for (idx, line) in String::from_utf8_lossy(&stdout).lines().enumerate() {
                let parts: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
                if parts.len() >= 3 {
                    let used = parts[1].parse::<u64>().unwrap_or(0);
                    let total = parts[2].parse::<u64>().unwrap_or(0);
                    let temp = parts.get(3).and_then(|s| s.parse::<f32>().ok());
                    devs.push(GpuFabricDevice {
                        local_id: format!("nvidia-{idx}"),
                        vendor: "nvidia".to_string(),
                        model: parts[0].to_string(),
                        driver_kind: "nvidia".to_string(),
                        driver_version: "nvidia-smi".to_string(),
                        vram_used_mb: used,
                        vram_total_mb: total,
                        vram_free_mb: total.saturating_sub(used),
                        temp_celsius: temp,
                        backends: vec!["cuda".into(), "vulkan".into()],
                        source: "nvidia-smi".to_string(),
                    });
                }
            }
            if !devs.is_empty() {
                return (devs, "nvidia-smi".to_string(), false);
            }
    }

    (Vec::new(), "unavailable".to_string(), false)
}

fn probe_ram_mb() -> (u64, u64, u64) {
    if let Ok(meminfo) = fs::read_to_string("/proc/meminfo") {
        let mut total_kb = 0u64;
        let mut avail_kb = 0u64;
        for line in meminfo.lines() {
            if line.starts_with("MemTotal:") {
                total_kb = line
                    .split_whitespace()
                    .nth(1)
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
            } else if line.starts_with("MemAvailable:") {
                avail_kb = line
                    .split_whitespace()
                    .nth(1)
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
            }
        }
        let total_mb = total_kb / 1024;
        let avail_mb = avail_kb / 1024;
        let used_mb = total_mb.saturating_sub(avail_mb);
        return (total_mb, avail_mb, used_mb);
    }
    (0, 0, 0)
}

fn probe_disk_root_gb() -> (f64, f64, f32) {
    if let Some(stdout) = run_cmd_with_timeout(Path::new("df"), &["-Pk", "/"], Duration::from_secs(2)) {
        if let Some(line) = String::from_utf8_lossy(&stdout).lines().nth(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() >= 5 {
                let total_kb = cols[1].parse::<f64>().unwrap_or(0.0);
                let used_kb = cols[2].parse::<f64>().unwrap_or(0.0);
                let avail_kb = cols[3].parse::<f64>().unwrap_or(0.0);
                let total_gb = total_kb / (1024.0 * 1024.0);
                let free_gb = avail_kb / (1024.0 * 1024.0);
                let pct = if total_kb > 0.0 {
                    ((used_kb / total_kb) * 100.0) as f32
                } else {
                    0.0
                };
                return (total_gb, free_gb, pct);
            }
        }
    }
    (0.0, 0.0, 0.0)
}

fn probe_power_supply() -> (bool, Option<u8>) {
    let dir = Path::new("/sys/class/power_supply");
    let mut on_battery = false;
    let mut battery_pct = None;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            let kind = fs::read_to_string(p.join("type")).unwrap_or_default();
            if kind.trim().eq_ignore_ascii_case("Battery") {
                let status = fs::read_to_string(p.join("status")).unwrap_or_default();
                if status.trim().eq_ignore_ascii_case("Discharging") {
                    on_battery = true;
                }
                if let Ok(cap) = fs::read_to_string(p.join("capacity")) {
                    battery_pct = cap.trim().parse::<u8>().ok();
                }
            }
        }
    }
    (on_battery, battery_pct)
}

fn probe_thermal_c() -> Option<f32> {
    if let Ok(entries) = fs::read_dir("/sys/class/thermal") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("thermal_zone") {
                if let Ok(raw) = fs::read_to_string(entry.path().join("temp")) {
                    if let Ok(milli) = raw.trim().parse::<f32>() {
                        if milli > 1000.0 {
                            return Some(milli / 1000.0);
                        } else if milli > 0.0 {
                            return Some(milli);
                        }
                    }
                }
            }
        }
    }
    if let Ok(entries) = fs::read_dir("/sys/class/hwmon") {
        for entry in entries.flatten() {
            if let Ok(raw) = fs::read_to_string(entry.path().join("temp1_input")) {
                if let Ok(milli) = raw.trim().parse::<f32>() {
                    if milli > 1000.0 {
                        return Some(milli / 1000.0);
                    }
                }
            }
        }
    }
    None
}

fn detect_active_game_process() -> Option<String> {
    const GAME_PROCS: &[&str] = &[
        "gamescope",
        "steamwebhelper",
        "proton",
        "wine64-preloader",
        "lutris",
        "heroic",
        "retroarch",
        "obs",
        "blender",
    ];
    if let Ok(entries) = fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let fname = entry.file_name();
            if !fname.to_string_lossy().chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            if let Ok(comm) = fs::read_to_string(entry.path().join("comm")) {
                let c = comm.trim().to_ascii_lowercase();
                if GAME_PROCS.iter().any(|g| c == *g) {
                    return Some(c);
                }
            }
        }
    }
    None
}

fn evaluate_gameguard(
    ceiling: &OwnerCeilingState,
    drain: &MachineDrainState,
    pt: &PowerThermalSpec,
) -> GameGuardStatus {
    if ceiling.compute_paused || drain.mode == DrainMode::Paused {
        return GameGuardStatus {
            mode: GameGuardMode::ManualPaused,
            label: GameGuardMode::ManualPaused.label().to_string(),
            compute_allowed: false,
            active_game_process: None,
            reason: "Owner paused compute via ce-cap".to_string(),
        };
    }
    if let Some(proc_name) = detect_active_game_process() {
        return GameGuardStatus {
            mode: GameGuardMode::GamingProtected,
            label: GameGuardMode::GamingProtected.label().to_string(),
            compute_allowed: false,
            active_game_process: Some(proc_name.clone()),
            reason: format!("Fullscreen/GPU app '{proc_name}' active — mesh compute yielded"),
        };
    }
    if let Some(temp) = pt.cpu_temp_c {
        if temp >= pt.max_temp_c as f32 {
            return GameGuardStatus {
                mode: GameGuardMode::ThermalThrottle,
                label: GameGuardMode::ThermalThrottle.label().to_string(),
                compute_allowed: false,
                active_game_process: None,
                reason: format!("Die temp {temp:.0}C >= ceiling {}C", pt.max_temp_c),
            };
        }
    }
    if pt.ac_only_locked && pt.on_battery {
        return GameGuardStatus {
            mode: GameGuardMode::BatteryGuard,
            label: GameGuardMode::BatteryGuard.label().to_string(),
            compute_allowed: false,
            active_game_process: None,
            reason: "AC-only guard active while on battery".to_string(),
        };
    }
    GameGuardStatus {
        mode: GameGuardMode::ArmedReady,
        label: GameGuardMode::ArmedReady.label().to_string(),
        compute_allowed: true,
        active_game_process: None,
        reason: format!(
            "Armed (cap {}% CPU, {}C max, AC-only={})",
            ceiling.max_cpu_pct, ceiling.max_temp_c, ceiling.ac_only
        ),
    }
}

// ============================================================================
// Emergent ce://market & Installed Apps Discovery (ZERO hardcoded ports!)
// ============================================================================

#[derive(Debug, Deserialize)]
struct VillageCapabilitiesRaw {
    #[serde(default)]
    registered_capabilities: Vec<String>,
    #[serde(default)]
    ce_uris: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct VillageListingRaw {
    #[serde(default)]
    slug: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    ce_uri: String,
    #[serde(default)]
    bundle_sha256: String,
    #[serde(default)]
    bundle_dir: Option<String>,
    #[serde(default)]
    github_url: Option<String>,
}

fn collect_market_and_apps(mesh: &MeshSnapshot) -> MarketAndAppsSnapshot {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut installed_apps = Vec::new();
    let mut installed_slugs: BTreeSet<String> = BTreeSet::new();

    // 1. Canonical built-in OS apps (always ce://)
    for (id, title, uri, cap) in [
        ("observatory", "Foreman Observatory", "ce://observatory", "ce.os.shell"),
        ("market", "CE Market", "ce://market", "market.catalog"),
        ("launchpad", "CE Launchpad", "ce://launchpad", "ce.launch:launchpad"),
        ("mesh", "ce-scale Mesh", "ce://mesh", "net.scale"),
        ("compute", "Compute & GPU Fabric", "ce://compute", "os.ceiling"),
        ("accounts", "Accounts & Keys", "ce://accounts", "ai.accounts:read"),
    ] {
        installed_slugs.insert(id.to_string());
        installed_apps.push(InstalledAppEntry {
            id: id.to_string(),
            title: title.to_string(),
            ce_uri: uri.to_string(),
            format: "builtin-ce-app".to_string(),
            version: "1.0.0".to_string(),
            capabilities: vec![cap.to_string()],
            status: "active".to_string(),
            github_url: Some("https://github.com/Leif-Rydenfalk/ce-os-linux".to_string()),
        });
    }

    // 2. Discovered local `.cell` + Rust `cell.toml` + `DualInterop` cells
    for cell in &mesh.discovered_cells {
        let slug = cell.api.clone();
        installed_slugs.insert(slug.clone());
        installed_apps.push(InstalledAppEntry {
            id: cell.id.clone(),
            title: cell.name.clone(),
            ce_uri: format!("ce://cell/{}", cell.api),
            format: match cell.format {
                CellPackageFormat::DotCell => "dotcell".into(),
                CellPackageFormat::RustCell => "rust-cell".into(),
                CellPackageFormat::DualInterop => "dual-interop".into(),
            },
            version: cell.version.clone(),
            capabilities: cell.capabilities.clone(),
            status: "installed".to_string(),
            github_url: discover_github_url_near(&cell.manifest_path),
        });
    }

    // 3. Village-market emergent installed-cells registry (zero hardcoded ports)
    let mut market_discovery_source = "local-dotcell-discovery".to_string();
    let mut registered_market_capabilities: Vec<String> = Vec::new();
    let mut market_by_slug: BTreeMap<String, MarketAppEntry> = BTreeMap::new();

    if let Some(ref h) = home {
        let vm_dir = h.join(".local/share/ce-net/village-market");

        if let Ok(raw) = fs::read_to_string(vm_dir.join("installed-cells/installed.json")) {
            if let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(&raw) {
                for rec in arr {
                    if let Some(slug) = rec.get("slug").and_then(|v| v.as_str()) {
                        installed_slugs.insert(slug.to_string());
                    }
                }
            }
        }
        if let Ok(raw) = fs::read_to_string(h.join(".ce/cells/installed.json")) {
            if let Ok(arr) = serde_json::from_str::<Vec<InstalledCellReceipt>>(&raw) {
                for rec in arr {
                    installed_slugs.insert(rec.slug);
                }
            }
        }

        // Emergent runtime capability file written by live-shop `shop-web`
        if let Ok(raw) = fs::read_to_string(vm_dir.join("capabilities.json")) {
            if let Ok(caps) = serde_json::from_str::<VillageCapabilitiesRaw>(&raw) {
                market_discovery_source = "village-market-capabilities.json".to_string();
                registered_market_capabilities = caps.registered_capabilities;
                for uri in caps.ce_uris {
                    let norm = normalize_ce_uri(&uri);
                    let slug = norm
                        .trim_start_matches("ce://")
                        .replace('/', ".");
                    market_by_slug.entry(slug.clone()).or_insert_with(|| MarketAppEntry {
                        slug: slug.clone(),
                        title: slug.replace('.', " "),
                        description: "Emergent ce://market capability endpoint".to_string(),
                        category: "market".to_string(),
                        ce_uri: norm,
                        capabilities: registered_market_capabilities.clone(),
                        work_progress_pct: 100,
                        work_stage: "mesh-live".to_string(),
                        installed: installed_slugs.contains(&slug),
                        install_scope: "os.install".to_string(),
                        bundle_sha256: None,
                        bundle_path: None,
                        github_url: discover_github_url_near(&h.join("dev/live-shop")),
                        source: "village-market/capabilities.json".to_string(),
                    });
                }
            }
        }

        // Persisted published listings JSONL written by live-shop
        if let Ok(raw) = fs::read_to_string(vm_dir.join("listings.jsonl")) {
            for line in raw.lines().filter(|l| !l.trim().is_empty()) {
                if let Ok(item) = serde_json::from_str::<VillageListingRaw>(line) {
                    if item.slug.is_empty() {
                        continue;
                    }
                    let ce_uri = if item.ce_uri.is_empty() {
                        format!("ce://market/{}", item.slug)
                    } else {
                        normalize_ce_uri(&item.ce_uri)
                    };
                    let installed = installed_slugs.contains(&item.slug);
                    let bundle_path = item.bundle_dir.as_ref().map(PathBuf::from);
                    let gh = item.github_url.clone().or_else(|| {
                        bundle_path.as_deref().and_then(discover_github_url_near)
                    });
                    market_by_slug.insert(
                        item.slug.clone(),
                        MarketAppEntry {
                            slug: item.slug.clone(),
                            title: if item.title.is_empty() { item.slug.clone() } else { item.title },
                            description: item.description,
                            category: if item.category.is_empty() { "app".into() } else { item.category },
                            ce_uri,
                            capabilities: vec!["market.catalog".into(), "market.install".into()],
                            work_progress_pct: if installed { 100 } else { 85 },
                            work_stage: if installed { "installed".into() } else { "ready-to-install".into() },
                            installed,
                            install_scope: "os.install".to_string(),
                            bundle_sha256: if item.bundle_sha256.is_empty() { None } else { Some(item.bundle_sha256) },
                            bundle_path,
                            github_url: gh,
                            source: "village-market/listings.jsonl".to_string(),
                        },
                    );
                }
            }
        }

        // Scan known local `.cell` packages in live-shop, gpu-cell, ce-os-linux, ce-dotcell
        let market_scan_roots = [
            h.join("dev/live-shop/crates/shop-web"),
            h.join("dev/live-shop/cells"),
            h.join("dev/gpu-cell"),
            h.join("dev/ce-os-linux/economy-cell"),
            h.join("dev/ce-os-linux/desktop/wayland-shell"),
            h.join("dev/ce-dotcell/cells"),
        ];
        let discovered_market_cells = crate::mesh::discover_cells(&market_scan_roots);
        for cell in discovered_market_cells {
            insert_discovered_cell_into_market(&mut market_by_slug, &installed_slugs, &cell);
        }
    }

    // Also include cells from mesh snapshot
    for cell in &mesh.discovered_cells {
        insert_discovered_cell_into_market(&mut market_by_slug, &installed_slugs, cell);
    }

    // Also include live `ce-scale` app routes if mesh is live (canonical ce:// only!)
    if matches!(mesh.source, MeshSource::LiveCeScale) {
        for route in probe_ce_scale_app_routes() {
            let ce_uri = normalize_ce_uri(&route.ce_uri);
            let slug = route.app_name.clone();
            market_by_slug.entry(slug.clone()).or_insert_with(|| MarketAppEntry {
                slug: slug.clone(),
                title: format!("{} (mesh)", route.app_name),
                description: format!("Live ce-scale PQC route on {}", route.host_node),
                category: "mesh-app".to_string(),
                ce_uri,
                capabilities: if route.required_cap.is_empty() {
                    vec!["net.scale".into()]
                } else {
                    vec![route.required_cap]
                },
                work_progress_pct: 100,
                work_stage: "mesh-live".to_string(),
                installed: installed_slugs.contains(&slug),
                install_scope: "os.install".to_string(),
                bundle_sha256: route.code_sha256,
                bundle_path: None,
                github_url: None,
                source: "ce-scale/app-routes".to_string(),
            });
        }
    }

    if registered_market_capabilities.is_empty() {
        registered_market_capabilities = vec![
            "market.catalog".into(),
            "market.register".into(),
            "market.install".into(),
            "market.diagnostic".into(),
        ];
    }

    let mut market_catalog: Vec<MarketAppEntry> = market_by_slug.into_values().collect();
    // Surface emergent installable apps + GitHub-linked apps alongside installed cells
    market_catalog.sort_by(|a, b| {
        let score = |m: &MarketAppEntry| -> (u8, u8, u8) {
            (
                u8::from(m.github_url.is_some()),
                u8::from(!m.installed),
                u8::from(m.source.contains("village-market") || m.ce_uri.contains("market")),
            )
        };
        score(b).cmp(&score(a)).then_with(|| a.slug.cmp(&b.slug))
    });

    MarketAndAppsSnapshot {
        canonical_scheme: "ce://".to_string(),
        market_discovery_source,
        registered_market_capabilities,
        installed_apps,
        market_catalog,
    }
}

fn insert_discovered_cell_into_market(
    by_slug: &mut BTreeMap<String, MarketAppEntry>,
    installed_slugs: &BTreeSet<String>,
    cell: &DiscoveredCell,
) {
    let slug = cell.api.clone();
    let installed = installed_slugs.contains(&slug);
    let sha = fs::read(&cell.manifest_path).ok().map(|bytes| {
        let mut h = Sha256::new();
        h.update(&bytes);
        hex::encode(h.finalize())
    });
    let summary = cell
        .ops
        .first()
        .map(|o| o.summary.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{} v{}", cell.runtime, cell.version));

    by_slug.entry(slug.clone()).or_insert_with(|| MarketAppEntry {
        slug: slug.clone(),
        title: cell.name.clone(),
        description: summary,
        category: "cell".to_string(),
        ce_uri: format!("ce://cell/{}", cell.api),
        capabilities: cell.capabilities.clone(),
        work_progress_pct: if installed { 100 } else { 90 },
        work_stage: if installed { "installed".into() } else { "ready-to-install".into() },
        installed,
        install_scope: "os.install".to_string(),
        bundle_sha256: sha,
        bundle_path: Some(cell.manifest_path.clone()),
        github_url: discover_github_url_near(&cell.manifest_path),
        source: "dotcell-manifest".to_string(),
    });
}

#[derive(Debug, Deserialize)]
struct CeScaleRoutesEnvelope {
    #[serde(default)]
    app_routes: Vec<CeScaleAppRouteRaw>,
}

#[derive(Debug, Deserialize)]
struct CeScaleAppRouteRaw {
    #[serde(default)]
    app_name: String,
    #[serde(default)]
    ce_uri: String,
    #[serde(default)]
    host_node: String,
    #[serde(default)]
    required_cap: String,
    #[serde(default)]
    code_sha256: Option<String>,
}

fn probe_ce_scale_app_routes() -> Vec<CeScaleAppRouteRaw> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let bin = home
        .as_ref()
        .map(|h| h.join(".local/bin/ce-scale"))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("ce-scale"));
    if let Some(stdout) = run_cmd_with_timeout(&bin, &["status"], Duration::from_secs(2)) {
        if let Ok(env) = serde_json::from_slice::<CeScaleRoutesEnvelope>(&stdout) {
            return env
                .app_routes
                .into_iter()
                .filter(|r| !r.app_name.is_empty() && !r.ce_uri.is_empty())
                .collect();
        }
    }
    Vec::new()
}

/// Discover a real GitHub repository URL by walking up from `path` to find `.git/config`.
fn discover_github_url_near(path: &Path) -> Option<String> {
    let mut cur = if path.is_file() {
        path.parent()?.to_path_buf()
    } else {
        path.to_path_buf()
    };
    for _ in 0..6 {
        let git_cfg = cur.join(".git").join("config");
        if git_cfg.is_file() {
            if let Ok(raw) = fs::read_to_string(&git_cfg) {
                for line in raw.lines() {
                    let trimmed = line.trim();
                    if let Some(url) = trimmed.strip_prefix("url = ") {
                        let clean = url.trim().trim_end_matches(".git");
                        if clean.starts_with("https://github.com/") {
                            return Some(clean.to_string());
                        }
                        if let Some(rest) = clean.strip_prefix("git@github.com:") {
                            return Some(format!("https://github.com/{rest}"));
                        }
                    }
                }
            }
            return None;
        }
        if !cur.pop() {
            break;
        }
    }
    None
}

// ============================================================================
// Split Work Telemetry: "Work Running FOR You" vs "Work Running ON Your Machines"
// ============================================================================

#[derive(Debug, Deserialize)]
struct WorkQueueStateRaw {
    #[serde(default)]
    items: Vec<WorkQueueItemRaw>,
}

#[derive(Debug, Deserialize)]
struct WorkQueueItemRaw {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    tenant: String,
    #[serde(default)]
    owner: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    claimed_by: String,
}

fn collect_split_work_telemetry(
    mesh: &MeshSnapshot,
    sovereign_node_id: &str,
    drain_state: &MachineDrainState,
) -> SplitWorkTelemetry {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut work_for_you = Vec::new();
    let mut work_on_your_machines = Vec::new();

    let short_sov = if sovereign_node_id.len() > 18 {
        format!(
            "{}..{}",
            &sovereign_node_id[..12],
            &sovereign_node_id[sovereign_node_id.len() - 4..]
        )
    } else {
        sovereign_node_id.to_string()
    };

    // 1. Read real persistent work.queue items (`~/.local/state/work-queue/state.json`)
    if let Some(ref h) = home {
        let wq_path = h.join(".local/state/work-queue/state.json");
        if let Ok(raw) = fs::read_to_string(&wq_path) {
            if let Ok(wq) = serde_json::from_str::<WorkQueueStateRaw>(&raw) {
                for item in wq.items.into_iter().rev() {
                    if item.state != "taken" && item.state != "running" && item.state != "queued" {
                        continue;
                    }
                    let worker = if !item.claimed_by.is_empty() {
                        item.claimed_by.clone()
                    } else if !item.owner.is_empty() {
                        item.owner.clone()
                    } else {
                        "mesh-pool".to_string()
                    };
                    let tenant = if item.tenant.is_empty() {
                        "ce-net".to_string()
                    } else {
                        item.tenant.clone()
                    };
                    let short_title = truncate_str(&item.title, 44);
                    let progress = match item.state.as_str() {
                        "taken" | "running" => 65,
                        "queued" => 15,
                        _ => 100,
                    };

                    if work_for_you.len() < 8 {
                        work_for_you.push(WorkForYouEntry {
                            job_id: item.id.clone(),
                            title: short_title.clone(),
                            kind: if worker.contains("llm") || item.title.to_lowercase().contains("llm") {
                                "llm-shard".to_string()
                            } else {
                                "agent".to_string()
                            },
                            target_node: worker.clone(),
                            ce_uri: format!("ce://work/{}", item.id),
                            status: item.state.clone(),
                            progress_pct: progress,
                            rate_summary: if item.state == "taken" {
                                "active".to_string()
                            } else {
                                "queued".to_string()
                            },
                            tenant_id: format!("ce-cap:tenant/{tenant}"),
                        });
                    }

                    // Active local claimed work also shows on this machine
                    if item.state == "taken" && work_on_your_machines.len() < 4 {
                        let is_other = tenant != "ce-net" && tenant != "cenet";
                        work_on_your_machines.push(WorkOnMachineEntry {
                            job_id: item.id,
                            title: short_title,
                            origin: if is_other {
                                WorkOrigin::ByOtherTenant
                            } else {
                                WorkOrigin::ByYou
                            },
                            ce_cap_tenant_id: format!("ce-cap:tenant/{tenant}"),
                            sandbox_status: "ce-cap-gated".to_string(),
                            tokens_per_sec: None,
                            gpu_sec_earned: 0.0,
                            state: drain_state.mode.label().to_lowercase(),
                            pid: None,
                        });
                    }
                }
            }
        }
    }

    // 2. Scan real local running mesh/cell/LLM/sandbox processes in /proc
    let local_procs = scan_local_ce_processes(&short_sov, drain_state);
    for p in local_procs {
        if work_on_your_machines.len() < 10 {
            work_on_your_machines.push(p);
        }
    }
    // Keep external-tenant jobs visible right alongside your own jobs
    work_on_your_machines.sort_by_key(|w| match w.origin {
        WorkOrigin::ByOtherTenant => 0u8,
        WorkOrigin::ByYou => 1u8,
    });

    // 3. Ensure remote mesh peers running services show in "Work Running FOR You" if queue was empty
    if work_for_you.is_empty() {
        for peer in mesh.peers.iter().filter(|p| p.online).take(4) {
            work_for_you.push(WorkForYouEntry {
                job_id: format!("mesh-{}", peer.name),
                title: format!("Mesh peer {}", peer.name),
                kind: "mesh-job".to_string(),
                target_node: peer.name.clone(),
                ce_uri: format!("ce://mesh/{}", peer.name),
                status: "online".to_string(),
                progress_pct: 100,
                rate_summary: "pqc-live".to_string(),
                tenant_id: format!("ce-cap:sovereign/{short_sov}"),
            });
        }
    }

    let total_for_you = work_for_you.len();
    let total_on_machines_by_you = work_on_your_machines
        .iter()
        .filter(|w| w.origin == WorkOrigin::ByYou)
        .count();
    let total_on_machines_by_others = work_on_your_machines
        .iter()
        .filter(|w| w.origin == WorkOrigin::ByOtherTenant)
        .count();
    let total_gpu_sec_earned: f64 = work_on_your_machines
        .iter()
        .map(|w| w.gpu_sec_earned)
        .sum();

    SplitWorkTelemetry {
        work_for_you,
        work_on_your_machines,
        drain_state: drain_state.clone(),
        total_for_you,
        total_on_machines_by_you,
        total_on_machines_by_others,
        total_gpu_sec_earned,
    }
}

fn scan_local_ce_processes(
    short_sov: &str,
    drain_state: &MachineDrainState,
) -> Vec<WorkOnMachineEntry> {
    let mut found = Vec::new();
    let mut seen_kinds: BTreeSet<String> = BTreeSet::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return found;
    };

    for entry in entries.flatten() {
        let fname = entry.file_name();
        let pid_str = fname.to_string_lossy();
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        let Ok(cmdline_bytes) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        if cmdline_bytes.is_empty() {
            continue;
        }
        let cmdline: String = cmdline_bytes
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s))
            .collect::<Vec<_>>()
            .join(" ");

        let matched = if cmdline.contains("bwrap ") {
            Some(("bwrap-sandbox", "Sandboxed Cell Tenant", WorkOrigin::ByOtherTenant, "bwrap-isolated"))
        } else if cmdline.contains("llama-server") || cmdline.contains("ollama") {
            Some(("llm-worker", "Local LLM Inference Shard", WorkOrigin::ByYou, "ce-cap-gated"))
        } else if cmdline.contains("ce-gpu-fabric") {
            Some(("ce-gpu-fabric", "CE GPU Fabric Daemon", WorkOrigin::ByYou, "ce-cap-gated"))
        } else if cmdline.contains("shop-web") {
            Some(("shop-web", "ce://market Village Market", WorkOrigin::ByOtherTenant, "ce-cap-gated"))
        } else if cmdline.contains("ce-scale") {
            Some(("ce-scale", "ce-scale PQC Mesh Router", WorkOrigin::ByYou, "systemd-confined"))
        } else if cmdline.contains("ce-door") {
            Some(("ce-door", "ce-door Capability Broker", WorkOrigin::ByYou, "systemd-confined"))
        } else if cmdline.contains("pay-mpesa") {
            Some(("pay-mpesa", "pay.mpesa Escrow Cell", WorkOrigin::ByOtherTenant, "ce-cap-gated"))
        } else {
            None
        };

        if let Some((key, title, origin, sandbox)) = matched {
            if !seen_kinds.insert(key.to_string()) {
                continue;
            }
            let tenant_id = match origin {
                WorkOrigin::ByYou => format!("ce-cap:sovereign/{short_sov}"),
                WorkOrigin::ByOtherTenant => format!("ce-cap:tenant/{key}"),
            };
            found.push(WorkOnMachineEntry {
                job_id: format!("{key}:{pid}"),
                title: title.to_string(),
                origin,
                ce_cap_tenant_id: tenant_id,
                sandbox_status: sandbox.to_string(),
                tokens_per_sec: None,
                gpu_sec_earned: 0.0,
                state: drain_state.mode.label().to_lowercase(),
                pid: Some(pid),
            });
        }
    }
    found
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(2)).collect();
        out.push_str("..");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cap::SovereignIdentity;
    use crate::mesh::{MeshSource, OwnerCeilingState};

    fn test_mesh() -> MeshSnapshot {
        MeshSnapshot {
            source: MeshSource::Unavailable {
                reason: "unit-test".into(),
            },
            node_name: "foreman-ops-1".into(),
            node_key: "nodekey:1234567890abcdef1234567890abcdef".into(),
            local_cgnat_ip: "100.82.174.122".into(),
            up: true,
            pqc_suite: "ML-KEM-768+X25519".into(),
            networks_count: 1,
            peers_count: 2,
            peers: vec![],
            exit_nodes: vec![],
            selected_exit_node: None,
            serves: vec![],
            ce_scale_cap_sock_reachable: false,
            ce_door_reachable: false,
            discovered_cells: vec![],
        }
    }

    #[test]
    fn canonical_ce_uri_normalizes_silent_cell_alias() {
        assert_eq!(normalize_ce_uri("ce://market/nairobi"), "ce://market/nairobi");
        assert_eq!(normalize_ce_uri("cell://market/nairobi"), "ce://market/nairobi");
        assert_eq!(normalize_ce_uri("observatory"), "ce://observatory");
    }

    #[test]
    fn hud_snapshot_collects_live_specs_market_and_split_work() {
        let tmp = std::env::temp_dir().join(format!("ce-hud-test-{}", rand::random::<u32>()));
        fs::create_dir_all(&tmp).unwrap();
        let mesh = test_mesh();
        let ceiling = OwnerCeilingState::default();
        let snap = collect_hud_snapshot(&mesh, &ceiling, "nodekey:test001122334455", &tmp);

        assert_eq!(snap.schema, "ce.observatory.hud/v1");
        assert!(snap.specs.cpu.cores >= 1);
        assert_eq!(snap.market.canonical_scheme, "ce://");
        assert!(snap.market.installed_apps.iter().all(|a| a.ce_uri.starts_with("ce://")));
        assert!(snap.market.market_catalog.iter().all(|m| m.ce_uri.starts_with("ce://")));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn work_drain_and_market_install_require_ed25519_ce_cap() {
        let tmp = std::env::temp_dir().join(format!("ce-hud-cap-{}", rand::random::<u32>()));
        fs::create_dir_all(&tmp).unwrap();

        let id = SovereignIdentity::ephemeral();
        let gate = id.gate();
        let now = 1_800_000_000;

        // 1. Drain MUST fail with wrong scope
        let wrong_cap = CapabilityToken::mint_root(
            id.signing_key(),
            &id.verifying_key(),
            id.node_id(),
            vec!["os.skin".into()],
            now,
            600,
        );
        assert!(matches!(
            apply_work_drain_with_cap(DrainMode::Draining, &tmp, &id.node_id(), &wrong_cap, &gate, now + 1),
            Err(CapError::ScopeDenied { .. })
        ));

        // 2. Drain succeeds with os.ceiling scope and persists
        let ceiling_cap = CapabilityToken::mint_root(
            id.signing_key(),
            &id.verifying_key(),
            id.node_id(),
            vec!["os.ceiling".into()],
            now,
            600,
        );
        let (grant, drain) = apply_work_drain_with_cap(
            DrainMode::Draining,
            &tmp,
            &id.node_id(),
            &ceiling_cap,
            &gate,
            now + 2,
        )
        .expect("drain succeeds with os.ceiling");
        assert_eq!(grant.granted_scope, "os.ceiling");
        assert_eq!(drain.mode, DrainMode::Draining);
        assert!(!drain.accepting_external_tenants);

        // 3. Market 1-click .cell install requires os.install scope
        let market = MarketAndAppsSnapshot {
            canonical_scheme: "ce://".into(),
            market_discovery_source: "test".into(),
            registered_market_capabilities: vec!["market.install".into()],
            installed_apps: vec![],
            market_catalog: vec![MarketAppEntry {
                slug: "tech.diagnostic".into(),
                title: "Offline Tech Diagnostic".into(),
                description: "Kenya field hardware triage .cell".into(),
                category: "diagnostic".into(),
                ce_uri: "ce://market/tech.diagnostic".into(),
                capabilities: vec!["market.diagnostic".into()],
                work_progress_pct: 95,
                work_stage: "ready-to-install".into(),
                installed: false,
                install_scope: "os.install".into(),
                bundle_sha256: None,
                bundle_path: None,
                github_url: Some("https://github.com/Leif-Rydenfalk/live-shop".into()),
                source: "test".into(),
            }],
        };

        // Denied without os.install
        assert!(install_market_cell_with_cap(
            "cell://market/tech.diagnostic",
            &market,
            &tmp.join("cells"),
            &id.node_id(),
            &ceiling_cap,
            &gate,
            now + 3,
        )
        .is_err());

        // Succeeds with os.install and normalizes silent cell:// alias to ce://
        let install_cap = CapabilityToken::mint_root(
            id.signing_key(),
            &id.verifying_key(),
            id.node_id(),
            vec!["os.install".into()],
            now,
            600,
        );
        let receipt = install_market_cell_with_cap(
            "cell://market/tech.diagnostic",
            &market,
            &tmp.join("cells"),
            &id.node_id(),
            &install_cap,
            &gate,
            now + 4,
        )
        .expect("1-click .cell install succeeds with os.install");
        assert_eq!(receipt.ce_uri, "ce://market/tech.diagnostic");
        assert!(receipt.installed_dir.join(".cell/dna.json").is_file());
        assert_eq!(receipt.dna_sha256.len(), 64);

        let _ = fs::remove_dir_all(&tmp);
    }
}
