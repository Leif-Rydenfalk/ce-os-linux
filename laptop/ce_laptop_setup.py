#!/usr/bin/env python3
"""
ce_laptop_setup.py — Raw AI Laptop First-Boot & Auto-Provisioning Engine for ce-os.

Runs on any freshly flashed or booted refurbished ThinkPad / Latitude / EliteBook:
  1. Profiles raw hardware (CPU, AVX2, RAM, NVMe, battery health, NIC)
  2. Issues a deterministic SHA-256 Hardware Passport
  3. Selects the optimal offline local LLM tier + generates ready-to-run llama.cpp/ollama config
  4. Binds the laptop to the Foreman + ce-net Business & Open Helping Ecosystem gateway so any
     user wanting to start a business, build a site, or close customers routes directly to Foreman!
"""
import hashlib
import json
import os
import platform
import shutil
import socket
import sys
import time

DEFAULT_FOREMAN_URL = os.environ.get(
    "CE_FOREMAN_UPSTREAM", "https://play.ce-net.com/play-api/os/api/foreman/intake"
)


def _read(path: str, default: str = "") -> str:
    try:
        with open(path, "r", encoding="utf-8", errors="ignore") as f:
            return f.read().strip()
    except Exception:
        return default


def profile_raw_laptop() -> dict:
    cpu_model = platform.processor() or platform.machine()
    avx2 = False
    cores = os.cpu_count() or 2
    if os.path.exists("/proc/cpuinfo"):
        txt = _read("/proc/cpuinfo")
        for line in txt.splitlines():
            low = line.lower()
            if low.startswith("model name") and cpu_model == (platform.processor() or platform.machine()):
                cpu_model = line.split(":", 1)[1].strip()
            if low.startswith("flags") and "avx2" in low:
                avx2 = True

    ram_mb = 8192
    if os.path.exists("/proc/meminfo"):
        for line in _read("/proc/meminfo").splitlines():
            if line.startswith("MemTotal:"):
                ram_mb = max(512, int(line.split()[1]) // 1024)
                break
    ram_gb = round(ram_mb / 1024.0, 1)

    du = shutil.disk_usage("/")
    disk_gb = round(du.total / (1024 ** 3), 1)
    disk_free_gb = round(du.free / (1024 ** 3), 1)

    bat_pct = None
    bat_health_pct = None
    for b in ("BAT0", "BAT1"):
        base = f"/sys/class/power_supply/{b}"
        if os.path.exists(base):
            try:
                bat_pct = int(_read(f"{base}/capacity", "0"))
                ef = int(_read(f"{base}/energy_full", "0") or _read(f"{base}/charge_full", "0") or 0)
                ed = int(_read(f"{base}/energy_full_design", "0") or _read(f"{base}/charge_full_design", "0") or 0)
                if ef > 0 and ed > 0:
                    bat_health_pct = min(100, round(ef * 100 / ed))
            except Exception:
                pass
            break

    # Pick optimal offline local LLM + cluster role
    if ram_gb >= 24:
        llm_tier = {"model": "Qwen3-30B-A3B-Q4_K_M", "size_gb": 18.0, "est_tok_s": 22 if avx2 else 12, "role": "pod-anchor-or-pro-dev"}
    elif ram_gb >= 12:
        llm_tier = {"model": "Qwen2.5-Coder-7B-Instruct-Q4_K_M", "size_gb": 4.7, "est_tok_s": 16 if avx2 else 9, "role": "builder-workstation-and-pod-worker"}
    elif ram_gb >= 6:
        llm_tier = {"model": "Qwen2.5-Coder-3B-Instruct-Q4_K_M", "size_gb": 2.0, "est_tok_s": 24 if avx2 else 14, "role": "student-workstation-and-speculative-drafter"}
    else:
        llm_tier = {"model": "Qwen2.5-1.5B-Instruct-Q4_K_M", "size_gb": 1.0, "est_tok_s": 28 if avx2 else 16, "role": "ultra-light-edge-drafter"}

    host = socket.gethostname()
    fp = f"{host}|{cpu_model}|{cores}|{ram_mb}|{disk_gb}"
    passport = hashlib.sha256(fp.encode()).hexdigest()

    return {
        "ok": True,
        "hostname": host,
        "arch": platform.machine(),
        "cpu_model": cpu_model,
        "cores": cores,
        "avx2": avx2,
        "ram_gb": ram_gb,
        "disk_gb": disk_gb,
        "disk_free_gb": disk_free_gb,
        "battery_pct": bat_pct,
        "battery_health_pct": bat_health_pct,
        "passport_sha256": passport,
        "passport_id": f"CE-{passport[:12].upper()}",
        "recommended_offline_llm": llm_tier,
        "foreman_upstream": DEFAULT_FOREMAN_URL,
        "ecosystem_mode": "open-helping-ecosystem",
        "provisioned_at": int(time.time()),
    }


def write_provision_config(data_dir: str) -> dict:
    os.makedirs(data_dir, exist_ok=True)
    prof = profile_raw_laptop()
    cfg_path = os.path.join(data_dir, "laptop-profile.json")
    with open(cfg_path, "w", encoding="utf-8") as f:
        json.dump(prof, f, indent=2)
    return {"profile": prof, "config_path": cfg_path}


if __name__ == "__main__":
    out_dir = sys.argv[1] if len(sys.argv) > 1 else os.environ.get("CE_OS_DATA", "/tmp/ce-os-laptop")
    res = write_provision_config(out_dir)
    print(json.dumps(res["profile"], indent=2))
