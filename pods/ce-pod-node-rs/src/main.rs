//! ce-pod-node — Zero-dependency Rust runtime for ce-os Solar Micro-Datacenter Pods.
//!
//! Built for 100 -> 10,000 refurbished laptops running distributed frontier MoE LLMs
//! (DeepSeek-R1 671B / Llama-4-Maverick 400B / Kenya-MoE-14B/30B):
//!   1. Fast INT8 Symmetric Activation Quantizer/Dequantizer (4x LAN bandwidth reduction for pipeline hops)
//!   2. ALICE DiLoCo Outer-Gradient Aggregator with Byzantine L2-Norm Poison-Gate & Nesterov momentum
//!   3. Native Linux Hardware & Battery SoC Profiler for KPLC Blackout Ride-Through scheduling
//!
//! Zero external crates so it compiles offline in <2s on any Nairobi ThinkPad or ARM64 edge server.

use std::env;
use std::fs;
use std::time::Instant;

/// INT8-quantized hidden-state activation packet transferred between laptop pipeline stages.
#[derive(Debug, Clone)]
pub struct Int8Packet {
    pub scale: f32,
    pub data: Vec<i8>,
}

/// Symmetric per-tensor INT8 quantization (FP32 -> INT8: 4x smaller over 1GbE LAN!).
pub fn quantize_f32_to_i8(src: &[f32]) -> Int8Packet {
    let mut max_abs = 0.0f32;
    for &v in src {
        let a = v.abs();
        if a > max_abs {
            max_abs = a;
        }
    }
    let scale = if max_abs > 1e-12 { max_abs / 127.0 } else { 1.0 };
    let inv_scale = 1.0 / scale;
    let mut data = Vec::with_capacity(src.len());
    for &v in src {
        let q = (v * inv_scale).round().clamp(-127.0, 127.0) as i8;
        data.push(q);
    }
    Int8Packet { scale, data }
}

pub fn dequantize_i8_to_f32(pkt: &Int8Packet) -> Vec<f32> {
    let s = pkt.scale;
    pkt.data.iter().map(|&q| (q as f32) * s).collect()
}

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    let mut dot = 0.0f64;
    let mut na = 0.0f64;
    let mut nb = 0.0f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let xf = x as f64;
        let yf = y as f64;
        dot += xf * yf;
        na += xf * xf;
        nb += yf * yf;
    }
    if na == 0.0 || nb == 0.0 {
        return 0.0;
    }
    (dot / (na.sqrt() * nb.sqrt())) as f32
}

/// ALICE DiLoCo outer-gradient submission from one laptop worker after H=50 local steps.
#[derive(Debug, Clone)]
pub struct WorkerDelta {
    pub node_id: String,
    pub local_steps: u32,
    pub delta_int8: Int8Packet,
}

#[derive(Debug)]
pub struct DiLoCoMergeResult {
    pub accepted: Vec<String>,
    pub rejected: Vec<(String, String)>,
    pub updated_weights: Vec<f32>,
    pub updated_momentum: Vec<f32>,
    pub mean_l2_norm: f32,
}

fn l2_norm(v: &[f32]) -> f32 {
    let sum: f64 = v.iter().map(|&x| (x as f64) * (x as f64)).sum();
    sum.sqrt() as f32
}

/// ALICE-Gate: Rejects NaN/Inf, low-step, or exploding Byzantine deltas (> max_norm),
/// averages honest INT8-compressed deltas, and applies outer Nesterov momentum!
pub fn diloco_merge_checked(
    global_weights: &[f32],
    outer_momentum: &[f32],
    submissions: &[WorkerDelta],
    max_l2_norm: f32,
    outer_lr: f32,
    beta: f32,
) -> DiLoCoMergeResult {
    let dim = global_weights.len();
    let mut acc = vec![0.0f64; dim];
    let mut accepted = Vec::new();
    let mut rejected = Vec::new();
    let mut norm_sum = 0.0f32;

    for sub in submissions {
        if sub.local_steps < 10 {
            rejected.push((sub.node_id.clone(), format!("too_few_steps({})", sub.local_steps)));
            continue;
        }
        if sub.delta_int8.data.len() != dim {
            rejected.push((sub.node_id.clone(), "dim_mismatch".to_string()));
            continue;
        }
        if !sub.delta_int8.scale.is_finite() || sub.delta_int8.scale <= 0.0 {
            rejected.push((sub.node_id.clone(), "non_finite_scale".to_string()));
            continue;
        }
        let deq = dequantize_i8_to_f32(&sub.delta_int8);
        let n = l2_norm(&deq);
        if !n.is_finite() || n > max_l2_norm {
            rejected.push((sub.node_id.clone(), format!("byzantine_norm({:.3} > {:.3})", n, max_l2_norm)));
            continue;
        }
        for i in 0..dim {
            acc[i] += deq[i] as f64;
        }
        norm_sum += n;
        accepted.push(sub.node_id.clone());
    }

    let mut new_w = global_weights.to_vec();
    let mut new_m = outer_momentum.to_vec();
    let count = accepted.len();
    if count > 0 {
        let inv = 1.0 / (count as f64);
        for i in 0..dim {
            let avg_g = (acc[i] * inv) as f32;
            let m_next = beta * outer_momentum[i] + avg_g;
            let nesterov = beta * m_next + avg_g;
            new_m[i] = m_next;
            new_w[i] = global_weights[i] - outer_lr * nesterov;
        }
    }

    DiLoCoMergeResult {
        accepted,
        rejected,
        updated_weights: new_w,
        updated_momentum: new_m,
        mean_l2_norm: if count > 0 { norm_sum / (count as f32) } else { 0.0 },
    }
}

fn read_trimmed(path: &str) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn probe_hardware_json() -> String {
    let arch = env::consts::ARCH;
    let os = env::consts::OS;
    let mut ram_mb: u64 = 0;
    if let Ok(mem) = fs::read_to_string("/proc/meminfo") {
        for line in mem.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                if let Some(kb) = rest.split_whitespace().next().and_then(|x| x.parse::<u64>().ok()) {
                    ram_mb = kb / 1024;
                    break;
                }
            }
        }
    }
    let mut bat_pct: Option<u32> = None;
    let mut bat_status = "AC_OR_DESKTOP".to_string();
    for b in ["BAT0", "BAT1"] {
        let p = format!("/sys/class/power_supply/{}/capacity", b);
        if let Some(c) = read_trimmed(&p).and_then(|s| s.parse::<u32>().ok()) {
            bat_pct = Some(c);
            bat_status = read_trimmed(&format!("/sys/class/power_supply/{}/status", b))
                .unwrap_or_else(|| "Unknown".to_string());
            break;
        }
    }
    let policy = if bat_status == "Discharging" {
        "SHED_TRAINING_KEEP_671B_INFERENCE_LIVE"
    } else {
        "FULL_CAPACITY_INFERENCE_AND_ALICE_DILOCO"
    };
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    format!(
        "{{\"ok\":true,\"binary\":\"ce-pod-node-rs\",\"arch\":\"{}\",\"os\":\"{}\",\"cores\":{},\"ram_mb\":{},\"battery_pct\":{},\"battery_status\":\"{}\",\"pod_policy\":\"{}\"}}",
        arch,
        os,
        cores,
        ram_mb,
        bat_pct.map(|v| v.to_string()).unwrap_or_else(|| "null".to_string()),
        bat_status,
        policy
    )
}

fn run_pipeline_bench() {
    // DeepSeek-R1 671B hidden_dim = 7168! Benchmark 2,000 pipeline stage activation hops!
    let hidden_dim: usize = 7168;
    let iters: usize = 2000;
    let mut hidden = vec![0.0f32; hidden_dim];
    for (i, v) in hidden.iter_mut().enumerate() {
        *v = ((i as f32) * 0.0137).sin() * 2.5 + ((i as f32) * 0.0041).cos() * 0.7;
    }

    let t0 = Instant::now();
    let mut last_cos = 0.0f32;
    let mut bytes_out = 0usize;
    for _ in 0..iters {
        let pkt = quantize_f32_to_i8(&hidden);
        bytes_out = pkt.data.len() + 4;
        let rec = dequantize_i8_to_f32(&pkt);
        last_cos = cosine_similarity(&hidden, &rec);
    }
    let elapsed_s = t0.elapsed().as_secs_f64();
    let hops_per_sec = (iters as f64) / elapsed_s;
    let fp32_bytes = hidden_dim * 4;
    let gb_s = ((fp32_bytes * iters) as f64) / (1024.0 * 1024.0 * 1024.0) / elapsed_s;

    println!(
        "{{\"ok\":true,\"bench\":\"deepseek671b_int8_pipeline_hop\",\"hidden_dim\":{},\"iters\":{},\"fp32_bytes\":{},\"int8_bytes\":{},\"compression_x\":{:.2},\"cosine_sim\":{:.6},\"hops_per_sec\":{:.1},\"throughput_gb_s\":{:.2},\"us_per_hop\":{:.2}}}",
        hidden_dim,
        iters,
        fp32_bytes,
        bytes_out,
        (fp32_bytes as f64) / (bytes_out as f64),
        last_cos,
        hops_per_sec,
        gb_s,
        (elapsed_s * 1_000_000.0) / (iters as f64)
    );
}

fn run_diloco_demo() {
    let dim = 4096usize;
    let weights = vec![1.0f32; dim];
    let momentum = vec![0.0f32; dim];
    let honest_delta: Vec<f32> = (0..dim).map(|i| ((i as f32) * 0.01).sin() * 0.005).collect();
    let poison_delta: Vec<f32> = vec![12.0f32; dim]; // Huge L2 norm!

    let subs = vec![
        WorkerDelta { node_id: "t480-nairobi-01".into(), local_steps: 50, delta_int8: quantize_f32_to_i8(&honest_delta) },
        WorkerDelta { node_id: "lat5400-nairobi-02".into(), local_steps: 50, delta_int8: quantize_f32_to_i8(&honest_delta) },
        WorkerDelta { node_id: "pod-kilimani-03".into(), local_steps: 50, delta_int8: quantize_f32_to_i8(&honest_delta) },
        WorkerDelta { node_id: "rogue-poison-99".into(), local_steps: 50, delta_int8: quantize_f32_to_i8(&poison_delta) },
    ];
    let res = diloco_merge_checked(&weights, &momentum, &subs, 5.0, 0.7, 0.9);
    println!(
        "{{\"ok\":true,\"bench\":\"alice_diloco_byzantine_gate\",\"dim\":{},\"accepted\":{},\"rejected\":{},\"mean_l2_norm\":{:.4},\"w0_after\":{:.6}}}",
        dim,
        res.accepted.len(),
        res.rejected.len(),
        res.mean_l2_norm,
        res.updated_weights[0]
    );
}

fn main() {
    let cmd = env::args().nth(1).unwrap_or_else(|| "bench".to_string());
    match cmd.as_str() {
        "probe" => println!("{}", probe_hardware_json()),
        "bench" => run_pipeline_bench(),
        "diloco-test" => run_diloco_demo(),
        "all" => {
            println!("{}", probe_hardware_json());
            run_pipeline_bench();
            run_diloco_demo();
        }
        _ => {
            eprintln!("Usage: ce-pod-node [probe|bench|diloco-test|all]");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int8_quantization_preserves_cosine_similarity_and_4x_compression() {
        let src: Vec<f32> = (0..7168).map(|i| ((i as f32) * 0.023).sin() * 3.0).collect();
        let pkt = quantize_f32_to_i8(&src);
        assert_eq!(pkt.data.len(), 7168);
        let rec = dequantize_i8_to_f32(&pkt);
        let cos = cosine_similarity(&src, &rec);
        assert!(cos > 0.9995, "expected cosine > 0.9995, got {}", cos);
    }

    #[test]
    fn alice_diloco_rejects_byzantine_poison_and_updates_honest() {
        let w = vec![1.0f32; 256];
        let m = vec![0.0f32; 256];
        let good = vec![0.01f32; 256];
        let bad = vec![50.0f32; 256];
        let subs = vec![
            WorkerDelta { node_id: "honest-1".into(), local_steps: 50, delta_int8: quantize_f32_to_i8(&good) },
            WorkerDelta { node_id: "honest-2".into(), local_steps: 50, delta_int8: quantize_f32_to_i8(&good) },
            WorkerDelta { node_id: "poison-1".into(), local_steps: 50, delta_int8: quantize_f32_to_i8(&bad) },
            WorkerDelta { node_id: "lazy-1".into(), local_steps: 2, delta_int8: quantize_f32_to_i8(&good) },
        ];
        let res = diloco_merge_checked(&w, &m, &subs, 5.0, 0.5, 0.9);
        assert_eq!(res.accepted.len(), 2);
        assert_eq!(res.rejected.len(), 2);
        assert!(res.updated_weights[0] < 1.0, "weights should step downward on positive gradient");
    }
}
