#!/usr/bin/env python3
"""
ce-os Cell-Based Distributed AI Operating System Server.

Everything is a navigable, linkable, persistent Cell in SQLite:
  - cell://nairobi/market.super     (Unified Marketplace: Games, Music, Clothes, Rides, Jobs, Laptops, Schools)
  - cell://nairobi/ai.local-agent   (Offline Local LLM Agent & CBC/KCSE Tutor)
  - cell://nairobi/factory.bench    (Hardware Triage, QR Passport & Parts-Graph Auto-Matcher)
  - cell://nairobi/civic.ledger     (SHA-256 Anti-Corruption Public Infrastructure Ledger)
  - cell://nairobi/edu.schools      (Nairobi Schools & Offline Education Lab Hub)
  - cell://nairobi/mesh.fleet       (Real Multi-Device / Container / QEMU / Hetzner Fleet Test Matrix)
  - Plus dynamic user/agent-spawned Cells & typed Cell-to-Cell Links!

Zero external dependencies (Python 3 stdlib + SQLite) so it boots in <300ms and uses <25MB RAM.
"""
import hashlib
import threading
import hmac
import http.server
import ipaddress
import json
import os
import platform
import re
import shutil
import socket
import sqlite3
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

PORT = int(os.environ.get("CE_OS_PORT", "8080"))
HOST = os.environ.get("CE_OS_HOST", "0.0.0.0")
BASE_DIR = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.abspath(os.path.join(BASE_DIR, ".."))
for _sub in ("cells", "foreman_bridge", "pods", "laptop", "datacenter"):
    _p = os.path.join(REPO_ROOT, _sub)
    if _p not in sys.path:
        sys.path.insert(0, _p)

import ecosystem as eco  # type: ignore
import router as foreman_router  # type: ignore
import pod_controller  # type: ignore
import ce_laptop_setup  # type: ignore

DATA_DIR = os.environ.get("CE_OS_DATA", os.path.join(BASE_DIR, "data"))
DB_PATH = os.path.join(DATA_DIR, "ce_os.db")
START_TS = time.time()


# Rows this server seeds itself so a fresh install is not empty. They are examples: nobody sold, delivered, funded or
# verified anything in them. Every API row says so (`sample`), and counts come only from what people really did here.
SAMPLE_LISTINGS = {
    "lst_laptop_t480", "lst_laptop_lat5400", "lst_clothes_kitenge", "lst_clothes_sneakers", "lst_ride_boda",
    "lst_ride_container", "lst_job_mpesa", "lst_job_swahili", "lst_school_lab", "lst_music_harmony",
}
SAMPLE_CIVIC = eco.SEEDED_CHECKS
SAMPLE_UNITS = {"u_001", "u_002", "u_003", "u_004", "u_005"}


SAMPLE_ROWS = {
    "fm_seed_01", "app_mpesa_calc", "rew_01", "rew_02", "shop_kilimani", "shop_cbd", "shop_mombasa", "shop_kisumu",
    "kit_kibera_01", "kit_nakuru_02", "log_boda_01", "log_sgr_02", "cmp_rust_01", "cmp_lean_02", "cmp_qa_03",
}
# Pages made from what strangers type. `sandbox` gives them an origin of their own, so even a page that slips past the
# review cannot read this site's storage or call its API as this site.
SITE_CSP = "sandbox allow-popups allow-top-navigation-by-user-activation; default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'"
APP_CSP = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'"


def flagged(row):
    d = dict(row)
    d["sample"] = d.get("id") in SAMPLE_ROWS
    return d


def public_listing(row, orders_by_listing):
    d = dict(row)
    d["sample"] = d["id"] in SAMPLE_LISTINGS
    d["orders_count"] = orders_by_listing.get(d["id"], 0)
    if not re.match(r"(https?://|sites/[\w-]+$)", str(d.get("url") or "")):
        d["url"] = ""
    return d


def public_civic(row):
    d = dict(row)
    base = SAMPLE_CIVIC.get(d["id"])
    d["sample"] = base is not None
    if base is not None:
        d["verifications"] = max(0, int(d["verifications"]) - base)
        d["milestone"] = "Example entry: " + d["milestone"]
    return d


def get_db():
    os.makedirs(DATA_DIR, exist_ok=True)
    conn = sqlite3.connect(DB_PATH)
    conn.row_factory = sqlite3.Row
    return conn


def init_db():
    conn = get_db()
    c = conn.cursor()
    c.executescript(
        """
        CREATE TABLE IF NOT EXISTS cells (
            id TEXT PRIMARY KEY,
            uri TEXT NOT NULL,
            kind TEXT NOT NULL,
            title TEXT NOT NULL,
            subtitle TEXT NOT NULL,
            accent TEXT DEFAULT '#38bdf8',
            x INTEGER DEFAULT 40,
            y INTEGER DEFAULT 40,
            w INTEGER DEFAULT 360,
            h INTEGER DEFAULT 280,
            payload_json TEXT DEFAULT '{}',
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS cell_links (
            id TEXT PRIMARY KEY,
            src_id TEXT NOT NULL,
            dst_id TEXT NOT NULL,
            relation TEXT NOT NULL,
            created_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS fleet_runs (
            id TEXT PRIMARY KEY,
            node_name TEXT NOT NULL,
            provider TEXT NOT NULL,
            arch TEXT NOT NULL,
            runtime_kind TEXT NOT NULL,
            status TEXT NOT NULL,
            live_boot_s REAL DEFAULT 0,
            install_s REAL DEFAULT 0,
            disk_boot_s REAL DEFAULT 0,
            ram_mb INTEGER DEFAULT 0,
            summary TEXT NOT NULL,
            created_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS listings (
            id TEXT PRIMARY KEY,
            category TEXT NOT NULL,
            title TEXT NOT NULL,
            seller TEXT NOT NULL,
            location TEXT NOT NULL,
            price_kes INTEGER NOT NULL,
            fee_pct REAL DEFAULT 1.0,
            description TEXT NOT NULL,
            url TEXT DEFAULT '',
            status TEXT DEFAULT 'active',
            orders_count INTEGER DEFAULT 0,
            created_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS orders (
            id TEXT PRIMARY KEY,
            listing_id TEXT NOT NULL,
            buyer TEXT NOT NULL,
            mpesa_ref TEXT NOT NULL,
            amount_kes INTEGER NOT NULL,
            seller_payout_kes INTEGER NOT NULL,
            network_fee_kes INTEGER NOT NULL,
            escrow_status TEXT DEFAULT 'held_in_escrow',
            created_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS civic_projects (
            id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            ward TEXT NOT NULL,
            category TEXT NOT NULL,
            budget_kes INTEGER NOT NULL,
            disbursed_kes INTEGER NOT NULL,
            milestone TEXT NOT NULL,
            verifications INTEGER DEFAULT 0,
            prev_hash TEXT NOT NULL,
            entry_hash TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS factory_parts (
            id TEXT PRIMARY KEY,
            chassis TEXT NOT NULL,
            part_type TEXT NOT NULL,
            condition TEXT NOT NULL,
            qty INTEGER NOT NULL,
            cost_kes INTEGER NOT NULL,
            bin_code TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS factory_units (
            id TEXT PRIMARY KEY,
            chassis TEXT NOT NULL,
            serial TEXT NOT NULL,
            grade TEXT NOT NULL,
            needed_part TEXT DEFAULT '',
            status TEXT NOT NULL,
            passport_hash TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );
        """
    )
    now = int(time.time())

    if c.execute("SELECT COUNT(*) FROM cells").fetchone()[0] == 0:
        seed_cells = [
            ("cell_market",  "cell://nairobi/market.super",    "market",  "Unified Marketplace",         "Games · Music · Clothes · Rides · Jobs · AI Laptops (99% payout)", "#fbbf24", 24,  24,  430, 320, "{}", now),
            ("cell_ai",      "cell://nairobi/ai.local-agent",  "ai",      "Local AI & Offline Tutor",    "Zero-internet Qwen/Llama + Campus LAN Mesh Pooling",              "#38bdf8", 480, 24,  390, 320, "{}", now),
            ("cell_factory", "cell://nairobi/factory.bench",   "factory", "Micro-Factory & Triage",      "Hardware Passport · Parts-Graph Auto-Matcher · PXE Flash",        "#34d399", 896, 24,  390, 320, "{}", now),
            ("cell_civic",   "cell://nairobi/civic.ledger",    "civic",   "Anti-Corruption Ledger",      "SHA-256 Hash-Chained Budgets · Citizen Verification",             "#fb7185", 24,  372, 430, 300, "{}", now),
            ("cell_schools", "cell://nairobi/edu.schools",     "schools", "Schools & Offline Knowledge", "CBC / KCSE STEM Labs · 20-Laptop School Cluster Kits",            "#a78bfa", 480, 372, 390, 300, "{}", now),
            ("cell_fleet",      "cell://nairobi/mesh.fleet",      "fleet",      "Real Fleet & Emulated Tests",     "Hetzner Ephemeral + KVM QEMU Old Laptops + Containers",           "#22d3ee", 896, 372, 390, 300, "{}", now),
            ("cell_apps",       "cell://global/apps.flagships",   "apps",       "Open-Source Flagship Cells",      "Emberwild 3D (play.ce-net.com) · Harmony DAW (music.ce-net.com)", "#f59e0b", 24,  700, 620, 210, "{}", now),
            ("cell_datacenter", "cell://nairobi/dc.cluster-llm",  "datacenter", "Laptop Datacenter & ALICE Swarm", "100 -> 10,000 Refurbished Laptops · DeepSeek-R1 671B MoE + DiLoCo", "#c084fc", 668, 700, 618, 210, "{}", now),
        ]
        c.executemany("INSERT INTO cells VALUES (?,?,?,?,?,?,?,?,?,?,?,?)", seed_cells)

    if c.execute("SELECT COUNT(*) FROM cell_links").fetchone()[0] == 0:
        seed_links = [
            ("lnk_1", "cell_factory",    "cell_market",     "publishes_verified_laptops", now),
            ("lnk_2", "cell_ai",         "cell_schools",    "powers_offline_tutor",       now),
            ("lnk_3", "cell_fleet",      "cell_ai",         "pools_mesh_ram",             now),
            ("lnk_4", "cell_schools",    "cell_civic",      "audits_school_funding",      now),
            ("lnk_5", "cell_apps",       "cell_market",     "lists_games_and_music",      now),
            ("lnk_6", "cell_factory",    "cell_fleet",      "verifies_os_images",         now),
            ("lnk_7", "cell_datacenter", "cell_ai",         "shards_671b_moe_llm",        now),
            ("lnk_8", "cell_datacenter", "cell_fleet",      "runs_alice_diloco",          now),
        ]
        c.executemany("INSERT INTO cell_links VALUES (?,?,?,?,?)", seed_links)

    # Ensure Datacenter, Foreman, Solar Pods & Trana/Ecosystem cells exist even on upgraded databases
    c.execute(
        "INSERT OR IGNORE INTO cells VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",
        ("cell_datacenter", "cell://nairobi/dc.cluster-llm", "datacenter", "Laptop Datacenter & ALICE Swarm", "100 -> 10,000 Refurbished Laptops · DeepSeek-R1 671B MoE + DiLoCo", "#c084fc", 668, 700, 618, 220, "{}", now),
    )
    c.execute(
        "INSERT OR IGNORE INTO cells VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",
        ("cell_foreman", "cell://nairobi/foreman.intake", "foreman", "Foreman Business & Site Builder", "Start a Business -> Auto-Route to Foreman + Instant Live Storefront + Deal Closing", "#10b981", 24, 945, 420, 310, "{}", now),
    )
    c.execute(
        "INSERT OR IGNORE INTO cells VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",
        ("cell_pods", "cell://nairobi/pods.solar-dc", "pods", "Zero-UPS Solar Micro-DC Pods", "100 Salvaged Motherboards · Built-In Battery UPS · OpenSCAD CAD · 100/1000x Efficiency", "#f59e0b", 468, 945, 405, 310, "{}", now),
    )
    c.execute(
        "INSERT OR IGNORE INTO cells VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",
        ("cell_trana", "cell://nairobi/trana.ecosystem", "trana", "Trana Goals, Apps & 10-Idea Mesh", "trana.ask · html.review 99% App Store · Civic Audit · Boda 99% · Compute Exchange", "#38bdf8", 896, 945, 390, 310, "{}", now),
    )
    c.execute("INSERT OR IGNORE INTO cell_links VALUES (?,?,?,?,?)", ("lnk_7", "cell_datacenter", "cell_ai", "shards_671b_moe_llm", now))
    c.execute("INSERT OR IGNORE INTO cell_links VALUES (?,?,?,?,?)", ("lnk_8", "cell_datacenter", "cell_fleet", "runs_alice_diloco", now))
    c.execute("INSERT OR IGNORE INTO cell_links VALUES (?,?,?,?,?)", ("lnk_9", "cell_ai", "cell_foreman", "routes_business_leads", now))
    c.execute("INSERT OR IGNORE INTO cell_links VALUES (?,?,?,?,?)", ("lnk_10", "cell_trana", "cell_foreman", "closes_deals_and_sites", now))
    c.execute("INSERT OR IGNORE INTO cell_links VALUES (?,?,?,?,?)", ("lnk_11", "cell_pods", "cell_datacenter", "hosts_100_laptop_pods", now))
    eco.init_ecosystem_tables(conn)

    if c.execute("SELECT COUNT(*) FROM fleet_runs").fetchone()[0] == 0:
        seed_runs = [
            ("run_debian_qemu", "debian-kvm-old-laptop", "Local Mesh (Debian x86_64 KVM)", "x86_64", "qemu-kvm-vm", "PASS", 8.07, 36.0, 12.09, 209, "Emulated 2-core 4GB old laptop: Live PXE 8.07s -> Zero-touch /dev/sda install 36s -> Cold disk boot 12.09s (209MB RAM)", now),
        ]
        c.executemany("INSERT INTO fleet_runs VALUES (?,?,?,?,?,?,?,?,?,?,?,?)", seed_runs)

    if c.execute("SELECT COUNT(*) FROM listings").fetchone()[0] == 0:
        seed_listings = [
            ("lst_laptop_t480", "laptops", "ThinkPad T480 AI Edition (16GB RAM · 512GB NVMe · ce-os)", "ce-factory Nairobi #1", "Kilimani, Nairobi", 29500, 1.0, "Refurbished US corporate ThinkPad T480 pre-installed with ce-os, offline Qwen2.5-Coder-7B LLM, local coding agents, Harmony DAW & Emberwild. Signed QR Hardware Passport + 6-month warranty.", "", "active", 14, now),
            ("lst_laptop_lat5400", "laptops", "Dell Latitude 5400 Student Builder (16GB · 256GB NVMe)", "ce-factory Nairobi #1", "UoN / CBD, Nairobi", 25800, 1.0, "Lipa Mdogo Mdogo M-Pesa plan available. Runs offline AI tutor, KCSE/University STEM packs, coding agent, and joins campus LAN LLM pools.", "", "active", 23, now),
            ("lst_game_emberwild", "games", "Emberwild Open-Source 3D Voxel Engine + Rust Multiplayer", "Leif & Nairobi Guild", "Global / Nairobi", 0, 1.0, "Play free in browser or fork & sell mods/worlds keeping 99% under Open Creator Commerce.", "https://play.ce-net.com/emberwild/", "active", 184, now),
            ("lst_music_harmony", "music", "Harmony Browser DAW + Nairobi Afrobeats & Gengetone Pack", "Westlands Sound Lab", "Westlands, Nairobi", 1500, 1.0, "Full 104-synth & orchestral DAW pre-installed free + custom Nairobi drum & vocal stem pack (99% payout via M-Pesa).", "https://music.ce-net.com/", "active", 42, now),
            ("lst_clothes_kitenge", "clothes", "Custom Tailored Tech-Wear Kitenge Jacket (48h Nairobi Delivery)", "Amina Stitch Studio", "Gikomba / Ngong Rd", 4200, 1.0, "Hand-tailored breathable cotton jacket with hidden laptop-charger & phone pockets. M-Pesa escrow released on QR delivery scan.", "", "active", 19, now),
            ("lst_clothes_sneakers", "clothes", "Nairobi Street Leather Low-Tops (Handcrafted Local Pair)", "Kibera Craft Collective", "Ngong Rd, Nairobi", 3600, 1.0, "Full-grain Kenyan leather stitched locally. Direct maker-to-buyer via ce-os escrow.", "", "active", 11, now),
            ("lst_ride_boda", "rides", "Zero-Extraction Boda-Boda & Parcel Express (Westlands <-> CBD)", "Juma & 42 Verified Riders", "Nairobi Metro", 250, 1.0, "Drivers keep 99% of every fare (vs 70% on foreign apps). Instant M-Pesa settlement on arrival QR scan.", "", "active", 312, now),
            ("lst_ride_container", "rides", "Mombasa ICD -> Nairobi SGR Pallet Shuttle (20ft Laptop Lots)", "Rift Logistics Co-op", "Mombasa -> Nairobi", 18500, 1.0, "GPS-logged container & pallet transport with cryptographic handoff proof at every checkpoint.", "", "active", 7, now),
            ("lst_job_mpesa", "jobs", "Bounty: Build Safaricom Daraja M-Pesa Escrow Cell in Rust", "ce-net Core Bounty", "Nairobi / Remote", 45000, 0.0, "Open-source Rust cell handling STK Push + B2C payouts with verifiable receipts. Paid via M-Pesa on merged PR.", "", "active", 3, now),
            ("lst_job_swahili", "jobs", "Bounty: Fine-Tune Kiswahili + Sheng Offline Tutor LoRA (7B)", "Nairobi AI Guild", "JKUAT / Strathmore", 35000, 0.0, "Open dataset + LoRA adapter improving Kenyan CBC/KCSE math, physics, and Swahili explanations offline.", "", "active", 5, now),
            ("lst_school_lab", "schools", "20-Laptop Offline AI School Lab Bundle (LAN 70B LLM Cluster)", "ce-factory Education", "Kenya-Wide", 460000, 1.0, "20 refurbished ThinkPads + 24-port switch + offline Wikipedia/Khan/KCSE packs + alice-mesh LAN LLM pooling + public audit trail.", "", "active", 4, now),
        ]
        c.executemany("INSERT INTO listings VALUES (?,?,?,?,?,?,?,?,?,?,?,?)", seed_listings)

    if c.execute("SELECT COUNT(*) FROM civic_projects").fetchone()[0] == 0:
        prev = "0" * 64
        civic_seed = [
            ("civ_school_01", "Kibera Girls STEM Offline AI Lab (25 ce-os Laptops)", "Kibra, Nairobi", "Schools & Education", 650000, 650000, "Delivered & signed by Head Teacher + 18 student verifications", 18),
            ("civ_road_02", "Ngong Road Feeder Drainage & Pothole Repair (Section 4B)", "Kilimani, Nairobi", "Roads & Infrastructure", 1850000, 920000, "Phase 1 gravel compacted — awaiting 25 citizen photo verifications before Phase 2 release", 19),
            ("civ_water_03", "Solar Borehole Pump & Smart Flow Meter #12", "Embakasi East, Nairobi", "Water & Solar", 1200000, 1200000, "Live telemetry: 14,200 L/day clean water dispensed · 0 KES unexplained variance", 34),
            ("civ_clinic_04", "Community Clinic Cold-Chain Medicine Stock Ledger", "Kasarani, Nairobi", "Health & Transparency", 780000, 520000, "Batch #8841 insulin & vaccines QR-verified on arrival", 14),
        ]
        for pid, title, ward, cat, bud, disb, ms, ver in civic_seed:
            h = hashlib.sha256(f"{prev}|{pid}|{bud}|{disb}|{ms}".encode()).hexdigest()
            c.execute("INSERT INTO civic_projects VALUES (?,?,?,?,?,?,?,?,?,?,?)", (pid, title, ward, cat, bud, disb, ms, ver, prev, h, now))
            prev = h

    if c.execute("SELECT COUNT(*) FROM factory_parts").fetchone()[0] == 0:
        parts_seed = [
            ("prt_t480_ram", "ThinkPad T480", "DDR4-16GB", "Harvested-Tested", 34, 2400, "BIN-A01"),
            ("prt_t480_nvme", "ThinkPad T480", "NVMe-512GB", "New-Bulk", 28, 3800, "BIN-A02"),
            ("prt_t480_lcd", "ThinkPad T480", "IPS-1080p-LCD", "Harvested-GradeA", 12, 4100, "BIN-B04"),
            ("prt_t480_kbd", "ThinkPad T480", "US-Backlit-KBD", "Harvested-Clean", 19, 1400, "BIN-B09"),
            ("prt_lat_bat", "Dell Latitude 5400", "Battery-68Wh", "Verified-88pct", 16, 2900, "BIN-C02"),
            ("prt_lat_lcd", "Dell Latitude 5400", "IPS-1080p-LCD", "Harvested-GradeA", 9, 3900, "BIN-C05"),
            ("prt_hp_fan", "HP EliteBook 840 G6", "Thermal-Fan", "Ultrasonic-Cleaned", 22, 850, "BIN-D01"),
        ]
        c.executemany("INSERT INTO factory_parts VALUES (?,?,?,?,?,?,?)", parts_seed)

    if c.execute("SELECT COUNT(*) FROM factory_units").fetchone()[0] == 0:
        units_seed = [
            ("u_001", "ThinkPad T480", "PF1K9A01", "B", "IPS-1080p-LCD", "waiting_part", hashlib.sha256(b"PF1K9A01").hexdigest()[:16], now),
            ("u_002", "ThinkPad T480", "PF1K9A02", "B", "US-Backlit-KBD", "waiting_part", hashlib.sha256(b"PF1K9A02").hexdigest()[:16], now),
            ("u_003", "Dell Latitude 5400", "DL5400-882", "B", "Battery-68Wh", "waiting_part", hashlib.sha256(b"DL5400-882").hexdigest()[:16], now),
            ("u_004", "ThinkPad T480", "PF1K9A09", "A", "", "flashed_ready", hashlib.sha256(b"PF1K9A09").hexdigest()[:16], now),
            ("u_005", "HP EliteBook 840 G6", "HP840-411", "B", "Thermal-Fan", "waiting_part", hashlib.sha256(b"HP840-411").hexdigest()[:16], now),
        ]
        c.executemany("INSERT INTO factory_units VALUES (?,?,?,?,?,?,?,?)", units_seed)

    conn.commit()
    conn.close()


def read_text(path, default=""):
    try:
        with open(path, "r", encoding="utf-8", errors="ignore") as f:
            return f.read().strip()
    except Exception:
        return default


def collect_hardware_triage():
    cpu_model = platform.processor() or platform.machine()
    cpu_cores = os.cpu_count() or 1
    ram_total_mb = 0
    ram_avail_mb = 0
    if os.path.exists("/proc/cpuinfo"):
        for line in read_text("/proc/cpuinfo").splitlines():
            if line.lower().startswith("model name"):
                cpu_model = line.split(":", 1)[1].strip()
                break
    if os.path.exists("/proc/meminfo"):
        for line in read_text("/proc/meminfo").splitlines():
            if line.startswith("MemTotal:"):
                ram_total_mb = int(line.split()[1]) // 1024
            elif line.startswith("MemAvailable:"):
                ram_avail_mb = int(line.split()[1]) // 1024
    else:
        try:
            out = subprocess.check_output(["sysctl", "-n", "hw.memsize"], text=True).strip()
            ram_total_mb = int(out) // (1024 * 1024)
            ram_avail_mb = ram_total_mb // 2
        except Exception:
            ram_total_mb = 4096
            ram_avail_mb = 2048

    du = shutil.disk_usage("/")
    disk_total_gb = round(du.total / (1024 ** 3), 1)
    disk_free_gb = round(du.free / (1024 ** 3), 1)

    battery_pct = None
    battery_status = "AC / Desktop"
    for bat in ("BAT0", "BAT1"):
        cap_p = f"/sys/class/power_supply/{bat}/capacity"
        st_p = f"/sys/class/power_supply/{bat}/status"
        if os.path.exists(cap_p):
            try:
                battery_pct = int(read_text(cap_p, "0"))
                battery_status = read_text(st_p, "Unknown")
                break
            except Exception:
                pass

    boot_uptime_sec = round(time.time() - START_TS, 2)
    sys_uptime_sec = None
    if os.path.exists("/proc/uptime"):
        try:
            sys_uptime_sec = round(float(read_text("/proc/uptime").split()[0]), 2)
        except Exception:
            pass

    grade = "A"
    notes = []
    if ram_total_mb < 3500:
        grade = "B"
        notes.append("Upgrade RAM to 16GB DDR4 for fast 7B local LLM")
    elif ram_total_mb < 12000:
        notes.append("4-8GB RAM: ready for 1.5B-3B local LLM + LAN mesh pooling")
    else:
        notes.append("16GB+ RAM: ready for Qwen2.5-Coder-7B & DeepSeek-R1-7B offline")
    if disk_total_gb < 12:
        grade = "B"
        notes.append("Upgrade SSD to 256/512GB NVMe")

    llm_backend = "offline-built-in"
    ollama_host = os.environ.get("CE_OLLAMA_HOST", "127.0.0.1")
    for port, label in ((11434, "ollama"), (8081, "llama-server")):
        if port == PORT:
            continue
        try:
            s = socket.create_connection((ollama_host, port), timeout=0.15)
            s.close()
            if is_real_model_port(ollama_host, port, label):
                llm_backend = f"{label}@{port}"
                break
        except Exception:
            pass

    host_id = socket.gethostname()
    fp_raw = f"{host_id}|{cpu_model}|{cpu_cores}|{ram_total_mb}|{disk_total_gb}"
    passport_sha256 = hashlib.sha256(fp_raw.encode()).hexdigest()

    return {
        "ok": True,
        "os": "ce-os-cell-1.1",
        "hostname": host_id,
        "arch": platform.machine(),
        "kernel": platform.release(),
        "cpu_model": cpu_model,
        "cpu_cores": cpu_cores,
        "ram_total_mb": ram_total_mb,
        "ram_avail_mb": ram_avail_mb,
        "disk_total_gb": disk_total_gb,
        "disk_free_gb": disk_free_gb,
        "battery_pct": battery_pct,
        "battery_status": battery_status,
        "grade": grade,
        "recommendations": notes,
        "llm_backend": llm_backend,
        "daemon_uptime_sec": boot_uptime_sec,
        "system_uptime_sec": sys_uptime_sec,
        "passport_sha256": passport_sha256,
        "passport_short": f"CE-{passport_sha256[:12].upper()}",
        "mesh_peers": [
            {"id": host_id, "role": "Local ce-os Cell Host", "ram_gb": round(ram_total_mb / 1024, 1), "status": "online"},
        ],
    }


def is_pod_stand_in(d):
    """ce-pod-node answers on the model port even with no model attached: it times a ring pass over made-up numbers and
    returns that as a chat reply, under big model names. That is a transport test, not an answer."""
    if not isinstance(d, dict):
        return False
    if "ce_pod" in d:
        return True
    rows = d.get("data")
    return bool(rows) and all(m.get("owned_by") in ("ce-os-solar-pod", "alice-kenya-swarm") for m in rows if isinstance(m, dict))


def is_real_model_port(host, port, label):
    if label != "llama-server":
        return True
    try:
        with urllib.request.urlopen(f"http://{host}:{port}/v1/models", timeout=1.0) as r:
            return not is_pod_stand_in(json.loads(r.read().decode()))
    except Exception:
        return False


def query_local_llm(prompt, mode="general"):
    ollama_host = os.environ.get("CE_OLLAMA_HOST", "127.0.0.1")
    for url, kind in (
        (f"http://{ollama_host}:11434/api/generate", "ollama"),
        (f"http://{ollama_host}:8081/v1/chat/completions", "openai"),
    ):
        try:
            if kind == "ollama":
                body = json.dumps({"model": "qwen2.5-coder:7b", "prompt": prompt, "stream": False}).encode()
            else:
                body = json.dumps({"model": "local", "messages": [{"role": "user", "content": prompt}]}).encode()
            req = urllib.request.Request(url, data=body, headers={"Content-Type": "application/json"})
            with urllib.request.urlopen(req, timeout=2.5) as resp:
                data = json.loads(resp.read().decode())
                if kind == "ollama" and data.get("response"):
                    return {"ok": True, "engine": "ollama-local", "reply": data["response"]}
                if kind == "openai" and data.get("choices") and not is_pod_stand_in(data):
                    return {"ok": True, "engine": "llama.cpp-local", "reply": data["choices"][0]["message"]["content"]}
        except Exception:
            pass

    q = (prompt or "").strip().lower()
    triage = collect_hardware_triage()
    if any(w in q for w in ("triage", "hardware", "spec", "ram", "cpu", "battery", "laptop")):
        reply = (
            f"Hardware Passport {triage['passport_short']} (Grade {triage['grade']}):\n"
            f"- Host: {triage['hostname']} ({triage['arch']})\n"
            f"- CPU: {triage['cpu_model']} ({triage['cpu_cores']} cores)\n"
            f"- RAM: {triage['ram_total_mb']} MB total ({triage['ram_avail_mb']} MB free)\n"
            f"- Disk: {triage['disk_total_gb']} GB total ({triage['disk_free_gb']} GB free)\n"
            f"- Notes: {'; '.join(triage['recommendations'])}"
        )
    elif mode == "tutor" or any(w in q for w in ("math", "physics", "kcse", "cbc", "school", "quadratic")):
        reply = (
            "Offline AI Tutor (CBC / KCSE / STEM Ready):\n"
            "1. Break problems into Known values, Formula, Substitution, and Units.\n"
            "2. Quadratic ax^2 + bx + c = 0 -> Discriminant D = b^2 - 4ac -> x = (-b +/- sqrt(D)) / (2a).\n"
            "3. Link 5+ school laptops over LAN via alice-mesh to pool RAM for 32B-70B local models at 0 KES."
        )
    elif mode == "factory" or any(w in q for w in ("screw", "disassembl", "refurb", "container", "parts", "thinkpad")):
        reply = (
            "ce-factory Micro-Factory Cell:\n"
            "1. Standardize container intake on ThinkPad T480/T14, Dell Latitude 5400/5410, and HP EliteBook 840.\n"
            "2. Boot ce-triage USB -> Grade A flashes via 24-port PXE in ~36s; Grade B auto-pairs harvested parts.\n"
            "3. Overhead camera feeds robot-disassembly screw poses."
        )
    elif mode == "business" or any(w in q for w in ("mpesa", "m-pesa", "sell", "money", "business", "market", "ride")):
        reply = (
            "ce-os Commerce & M-Pesa Cell:\n"
            "- Every listing (laptops, games, music, clothes, rides, jobs) pays 99% directly to the seller/driver via M-Pesa escrow.\n"
            "- Spawn a custom Cell (+ New Cell) for your shop, cooperative, or school and link it directly into the Marketplace Cell."
        )
    else:
        reply = (
            f"ce-os Local AI Cell online on {triage['hostname']} ({triage['passport_short']}).\n"
            "Drop any GGUF model into /opt/ce-os/models or run Ollama on :11434 to attach Qwen2.5-Coder-7B / DeepSeek-R1-7B.\n"
            "Ask about hardware triage, KCSE tutoring, ThinkPad refurbishment, M-Pesa commerce, or civic ledger verification."
        )
    return {"ok": True, "engine": "ce-os-offline-agent", "reply": reply}


# POST is closed by default. A visitor may call only these (rate limited); everything else changes operator state or
# drives the pod and needs the operator token (Authorization: Bearer ...). No token configured means nobody passes.
PUBLIC_POSTS = frozenset((
    "/api/ai/chat", "/api/trana/ask", "/api/rag/search", "/api/foreman/intake", "/api/market/order",
    "/v1/chat/completions", "/v1/completions", "/v1/embeddings",
))
MAX_POST_BYTES = 1024 * 1024
RATE_WINDOW_S = 60.0
RATE_PER_CLIENT = 20
RATE_ALL_CLIENTS = 600  # per route, so flooding one route does not close the others
RATE_DENIED_PER_CLIENT = 30
_RATE_LOCK = threading.Lock()
_HITS = {}


def load_admin_token():
    token = (os.environ.get("CE_OS_ADMIN_TOKEN") or "").strip()
    if token:
        return token
    try:
        ce_key = shutil.which("ce-key") or os.path.expanduser("~/.local/bin/ce-key")  # a service PATH is short
        return subprocess.check_output([ce_key, "get", "CE_OS_ADMIN_TOKEN"], timeout=10, text=True, stderr=subprocess.DEVNULL).strip()
    except (OSError, subprocess.SubprocessError):
        return ""


ADMIN_TOKEN = ""  # set in main()


def rate_ok(key, limit):
    now = time.monotonic()
    with _RATE_LOCK:
        if len(_HITS) > 4096:  # forget idle clients so the table cannot grow without end
            for k in [k for k, v in _HITS.items() if not v or v[-1] < now - RATE_WINDOW_S]:
                del _HITS[k]
        hits = _HITS.setdefault(key, [])
        hits[:] = [t for t in hits if t >= now - RATE_WINDOW_S]
        if len(hits) >= limit:
            return False
        hits.append(now)
        return True


class CeOsHandler(http.server.BaseHTTPRequestHandler):
    timeout = 20

    def is_operator(self):
        auth = (self.headers.get("Authorization") or "").strip()
        if not ADMIN_TOKEN or not auth.lower().startswith("bearer "):
            return False
        return hmac.compare_digest(auth[7:].strip().encode("utf-8"), ADMIN_TOKEN.encode("utf-8"))

    def client_id(self):
        # The server listens on loopback behind Cloudflare and the play-hub proxy, which pass the visitor's address on.
        addr = (self.headers.get("CF-Connecting-IP") or self.client_address[0]).strip()[:64]
        try:
            ip = ipaddress.ip_address(addr)
        except ValueError:
            return addr
        # one IPv6 subscriber holds a whole /64, so it counts as one visitor
        return str(ipaddress.ip_network(f"{ip}/64", strict=False)) if ip.version == 6 else addr

    def refuse(self, code, error):
        self.send_json({"ok": False, "error": error}, code)

    def gate_post(self, path):
        """True if this POST may run; otherwise the refusal has been sent."""
        if self.is_operator():
            return True
        client = self.client_id()
        if path not in PUBLIC_POSTS:
            if not rate_ok("denied:" + client, RATE_DENIED_PER_CLIENT):
                self.refuse(429, "rate_limited")
            else:
                self.refuse(401, "operator_sign_in_required")
            return False
        if not (rate_ok("client:" + path + " " + client, RATE_PER_CLIENT) and rate_ok("all:" + path, RATE_ALL_CLIENTS)):
            self.refuse(429, "rate_limited")
            return False
        return True
    def log_message(self, fmt, *args):
        sys.stderr.write(f"[ce-os] {self.address_string()} - {fmt % args}\n")

    def send_json(self, obj, code=200):
        raw = json.dumps(obj, ensure_ascii=False).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(raw)))
        self.send_header("Cache-Control", "no-cache")
        self.end_headers()
        self.wfile.write(raw)

    def _strip_prefix(self, path):
        for pfx in ("/play-api/os", "/os"):
            if path == pfx:
                return "/"
            if path.startswith(pfx + "/"):
                return path[len(pfx):]
        return path

    def do_OPTIONS(self):
        self.send_response(204)
        self.send_header("Access-Control-Allow-Origin", "*")
        self.send_header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
        self.send_header("Access-Control-Allow-Headers", "Content-Type, Authorization")
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_GET(self):
        parsed = urllib.parse.urlparse(self.path)
        path = self._strip_prefix(parsed.path)
        qs = urllib.parse.parse_qs(parsed.query)

        if path in ("/", "/index.html"):
            fp = os.path.join(BASE_DIR, "index.html")
            raw = open(fp, "rb").read()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(raw)))
            self.send_header("Cache-Control", "no-cache")
            self.end_headers()
            self.wfile.write(raw)
            return

        if path in ("/health", "/api/health", "/api/triage"):
            self.send_json(collect_hardware_triage())
            return

        if path == "/api/cells":
            conn = get_db()
            cells = [dict(r) for r in conn.execute("SELECT * FROM cells ORDER BY y, x").fetchall()]
            links = [dict(r) for r in conn.execute("SELECT * FROM cell_links ORDER BY created_at").fetchall()]
            conn.close()
            self.send_json({"ok": True, "cells": cells, "links": links})
            return

        if path == "/api/fleet/runs":
            conn = get_db()
            runs = [dict(r) for r in conn.execute("SELECT * FROM fleet_runs ORDER BY created_at DESC LIMIT 30").fetchall()]
            conn.close()
            self.send_json({"ok": True, "runs": runs})
            return

        if path == "/api/datacenter/plan":
            dc_dir = os.path.abspath(os.path.join(BASE_DIR, "..", "datacenter"))
            if dc_dir not in sys.path:
                sys.path.insert(0, dc_dir)
            import cluster_llm  # type: ignore
            n = int((qs.get("laptops") or ["100"])[0])
            ram = float((qs.get("ram_gb") or ["16"])[0])
            cores = int((qs.get("cores") or ["4"])[0])
            self.send_json({"ok": True, "plan": cluster_llm.plan_datacenter(n, ram, cores)})
            return

        if path == "/api/market/listings":
            cat = (qs.get("category") or [""])[0].strip()
            q = (qs.get("q") or [""])[0].strip().lower()
            conn = get_db()
            rows = conn.execute("SELECT * FROM listings ORDER BY orders_count DESC, created_at DESC").fetchall()
            orders = conn.execute("SELECT * FROM orders ORDER BY created_at DESC LIMIT 20").fetchall()
            counts = dict(conn.execute("SELECT listing_id, COUNT(*) FROM orders GROUP BY listing_id").fetchall())
            conn.close()
            items = [public_listing(r, counts) for r in rows if r["title"] != "Nairobi Open Venture — Nairobi Open Venture"]
            seen = set()  # the same post sent twice is one post
            items = [x for x in items if not ((x["title"], x["seller"]) in seen or seen.add((x["title"], x["seller"])))]
            # Drafts made by the public intake form are unchecked visitor text: they never lead the market.
            items.sort(key=lambda x: (x["id"].startswith("lst_fm_"), x["sample"], -x["orders_count"], -int(x["created_at"])))
            if cat and cat != "all":
                items = [x for x in items if x["category"] == cat]
            if q:
                items = [x for x in items if q in x["title"].lower() or q in x["description"].lower() or q in x["location"].lower()]
            self.send_json({"ok": True, "listings": items, "recent_orders": [dict(o) for o in orders]})
            return

        if path == "/api/civic/projects":
            conn = get_db()
            rows = conn.execute("SELECT * FROM civic_projects ORDER BY updated_at DESC").fetchall()
            conn.close()
            self.send_json({"ok": True, "projects": [public_civic(r) for r in rows]})
            return

        if path == "/api/factory/state":
            conn = get_db()
            parts = [dict(r) for r in conn.execute("SELECT * FROM factory_parts ORDER BY chassis, part_type").fetchall()]
            units = [dict(r) for r in conn.execute("SELECT * FROM factory_units ORDER BY updated_at DESC").fetchall()]
            conn.close()
            matches = []
            for u in units:
                if u["status"] == "waiting_part" and u["needed_part"]:
                    hit = next((p for p in parts if p["chassis"] == u["chassis"] and p["part_type"] == u["needed_part"] and p["qty"] > 0), None)
                    if hit:
                        matches.append({"unit_id": u["id"], "serial": u["serial"], "chassis": u["chassis"], "part_id": hit["id"], "part_type": hit["part_type"], "bin_code": hit["bin_code"], "available_qty": hit["qty"]})
            self.send_json({"ok": True, "parts": parts, "units": units, "auto_matches": matches})
            return

        # --- Raw AI Laptop Provisioning Profile ---
        if path == "/api/laptop/profile":
            self.send_json(ce_laptop_setup.profile_raw_laptop())
            return

        # --- Live Generated Entrepreneur Storefronts (/sites/<slug>) ---
        if path.startswith("/sites/"):
            slug = path[len("/sites/"):].strip("/")
            conn = get_db()
            row = conn.execute("SELECT * FROM foreman_requests WHERE site_slug=? ORDER BY created_at DESC LIMIT 1", (slug,)).fetchone()
            conn.close()
            if not row:
                self.send_json({"ok": False, "error": "site_not_found", "slug": slug}, 404)
                return
            # Drawn fresh from the fields, never from stored HTML: pages stored before 2026-12-17 carried inline script.
            fields = {**dict(row), "suggested_starter_offer_kes": row["starter_offer_kes"], "sample": row["id"] in SAMPLE_ROWS}
            raw = eco.foreman_router.generate_business_site_html(fields).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Security-Policy", SITE_CSP)
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
            return

        # --- Sandboxed Trana Mini-Apps (/apps/<id>) ---
        if path.startswith("/apps/"):
            aid = path[len("/apps/"):].strip("/")
            conn = get_db()
            row = conn.execute("SELECT html_content, csp_header FROM trana_mini_apps WHERE id=?", (aid,)).fetchone()
            conn.close()
            if not row:
                self.send_json({"ok": False, "error": "app_not_found"}, 404)
                return
            raw = row["html_content"].encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Security-Policy", APP_CSP)
            self.send_header("X-Frame-Options", "SAMEORIGIN")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
            return

        # --- Foreman Business Intake & Generated Sites ---
        if path == "/api/foreman/requests":
            conn = get_db()
            rows = [flagged(r) for r in conn.execute("SELECT id,business_name,founder_name,location,idea,source_cell,foreman_lane,opportunity_kind,starter_offer_kes,decision,site_slug,playbook_json,status,created_at FROM foreman_requests ORDER BY created_at DESC LIMIT 30").fetchall()]
            conn.close()
            self.send_json({"ok": True, "requests": rows})
            return

        # --- Idea 3: Solar Micro-Datacenter Pods & Efficiency Calculator ---
        if path == "/api/pods/state":
            mode = (qs.get("mode") or ["solar_grid"])[0]
            n = int((qs.get("laptops") or ["100"])[0])
            self.send_json(pod_controller.simulate_pod_state(mode, n))
            return

        if path == "/api/pods/efficiency":
            n = int((qs.get("laptops") or ["100"])[0])
            ram = float((qs.get("ram_gb") or ["16"])[0])
            gpus = int((qs.get("gpu_nodes") or ["2"])[0])
            quant = (qs.get("quant") or ["Q4_K_M"])[0]
            self.send_json({"ok": True, "analysis": pod_controller.analyze_dc_efficiency(n, ram, gpus, quant)})
            return

        # --- Idea 1, 2, 5, 6, 7, 8, 9, 10 GET Endpoints ---
        if path == "/api/trana/spaces":
            conn = get_db()
            rows = [dict(r) for r in conn.execute("SELECT * FROM trana_spaces ORDER BY created_at DESC LIMIT 30").fetchall()]
            conn.close()
            self.send_json({"ok": True, "spaces": rows})
            return

        if path == "/api/apps":
            conn = get_db()
            rows = [flagged(r) for r in conn.execute("SELECT id,space_slug,title,author,price_kes,review_status,review_notes,installs,created_at FROM trana_mini_apps ORDER BY created_at DESC LIMIT 30").fetchall()]
            conn.close()
            self.send_json({"ok": True, "apps": rows})
            return

        if path == "/api/alice/rewards":
            conn = get_db()
            rows = [flagged(r) for r in conn.execute("SELECT * FROM alice_rewards ORDER BY created_at DESC LIMIT 30").fetchall()]
            conn.close()
            self.send_json({"ok": True, "rewards": rows, "total_paid_kes": sum(r["payout_kes"] for r in rows)})
            return

        if path == "/api/civic/audit":
            conn = get_db()
            res = eco.run_civic_audit(conn)
            conn.close()
            self.send_json(res)
            return

        if path == "/api/factory/federation":
            conn = get_db()
            shops = [flagged(r) for r in conn.execute("SELECT * FROM federated_shops ORDER BY city, shop_name").fetchall()]
            conn.close()
            self.send_json({"ok": True, "shops": shops, "total_teardown_clips": sum(s["teardown_clips"] for s in shops)})
            return

        if path == "/api/schools/kits":
            conn = get_db()
            kits = [flagged(r) for r in conn.execute("SELECT * FROM school_kits ORDER BY created_at DESC").fetchall()]
            conn.close()
            self.send_json({"ok": True, "kits": kits})
            return

        if path == "/api/logistics/jobs":
            conn = get_db()
            jobs = [flagged(r) for r in conn.execute("SELECT * FROM logistics_jobs ORDER BY created_at DESC LIMIT 30").fetchall()]
            conn.close()
            self.send_json({"ok": True, "jobs": jobs})
            return

        if path in ("/v1/models", "/v1/diloco/status", "/v1/pod/power", "/v1/pod/cluster", "/v1/pod/federation", "/v1/pod/federation-svg", "/v1/pod/launch-script", "/v1/pod/benchmark", "/v1/pod/topology-svg", "/v1/pod/env-export", "/v1/pod/agent-spec", "/v1/pod/scale-plan", "/metrics"):
            ollama_host = os.environ.get("CE_OLLAMA_HOST", "127.0.0.1")
            try:
                q_suffix = f"?{parsed.query}" if parsed.query else ""
                req = urllib.request.Request(f"http://{ollama_host}:8081{path}{q_suffix}", method="GET")
                with urllib.request.urlopen(req, timeout=3.0) as resp:
                    raw = resp.read()
                    if path == "/v1/models":
                        d = json.loads(raw.decode())
                        if is_pod_stand_in(d):  # list only what really answers: the hashing embedder
                            d["data"] = [m for m in d["data"] if m.get("id") == "ce-pod-embed-256"]
                            raw = json.dumps(d).encode()
                    self.send_response(resp.status)
                    self.send_header("Content-Type", resp.headers.get("Content-Type", "application/json"))
                    self.send_header("Access-Control-Allow-Origin", "*")
                    self.send_header("Content-Length", str(len(raw)))
                    self.end_headers()
                    self.wfile.write(raw)
                    return
            except Exception as e:
                self.send_json({"ok": False, "error": f"pod_gateway_offline: {e}"}, 503)
                return

        if path == "/api/pods/discover":
            if not self.is_operator():  # this makes the server send packets on its network
                self.refuse(401, "operator_sign_in_required")
                return
            target = (qs.get("target") or ["255.255.255.255:29950"])[0]
            ms = (qs.get("timeout_ms") or ["300"])[0]
            pods_dir = os.path.join(REPO_ROOT, "pods")
            candidates = [
                os.path.join(pods_dir, "ce-pod-node-arm64"),
                os.path.join(pods_dir, "ce-pod-node-x86_64"),
                os.path.join(pods_dir, "ce-pod-node"),
            ]
            bin_path = next((p for p in candidates if os.path.isfile(p) and os.access(p, os.X_OK)), None)
            if bin_path:
                try:
                    out = subprocess.check_output([bin_path, "discover-plan", target, str(int(ms))], timeout=3.0, text=True).strip()
                    self.send_json(json.loads(out))
                    return
                except Exception as e:
                    self.send_json({"ok": False, "error": f"discover_failed: {e}"}, 500)
                    return
            self.send_json({"ok": True, "discovered": 0, "note": "ce-pod-node binary not found locally", "recommended_llm": "Qwen2.5-Coder-7B-Q4_K_M"})
            return

        if path == "/api/exchange/bounties":
            conn = get_db()
            rows = [flagged(r) for r in conn.execute("SELECT * FROM compute_bounties ORDER BY created_at DESC LIMIT 30").fetchall()]
            conn.close()
            self.send_json({"ok": True, "bounties": rows})
            return

        if path == "/api/rag/docs":
            conn = get_db()
            eco.ensure_rag_seed(conn)
            rows = [dict(r) for r in conn.execute("SELECT id, pack, title, content, created_at FROM rag_docs ORDER BY created_at DESC LIMIT 50").fetchall()]
            conn.close()
            self.send_json({"ok": True, "docs": rows})
            return

        self.send_json({"ok": False, "error": "not_found"}, 404)

    def do_POST(self):
        parsed = urllib.parse.urlparse(self.path)
        path = self._strip_prefix(parsed.path)
        try:
            n = int(self.headers.get("Content-Length", "0") or 0)
        except ValueError:
            n = -1
        if n < 0 or n > MAX_POST_BYTES:
            self.close_connection = True
            self.refuse(413, "bad_or_too_large_body")
            return
        raw_body = self.rfile.read(n) if n else b""  # read before refusing, so the caller gets the answer, not a reset
        if not self.gate_post(path):
            return
        try:
            body = json.loads(raw_body.decode("utf-8")) if raw_body else {}
            if not isinstance(body, dict):
                raise ValueError("expected a JSON object")
        except Exception as e:
            self.send_json({"ok": False, "error": f"bad_json: {e}"}, 400)
            return

        now = int(time.time())
        if path == "/api/cells":
            title = str(body.get("title") or "").strip()
            kind = str(body.get("kind") or "doc").strip()
            sub = str(body.get("subtitle") or "Custom ce-net Cell").strip()
            accent = str(body.get("accent") or "#38bdf8").strip()
            x = int(body.get("x") or 668)
            y = int(body.get("y") or 700)
            link_to = str(body.get("link_to") or "").strip()
            note_text = str(body.get("note") or "").strip()
            if not title:
                self.send_json({"ok": False, "error": "title_required"}, 400)
                return
            slug = "".join(ch if ch.isalnum() else "-" for ch in title.lower()).strip("-")[:24] or "cell"
            cid = f"cell_{slug}_{now % 10000}"
            uri = f"cell://nairobi/{kind}.{slug}"
            conn = get_db()
            conn.execute(
                "INSERT INTO cells VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",
                (cid, uri, kind, title, sub, accent, x, y, 360, 210, json.dumps({"note": note_text}), now),
            )
            if link_to:
                lid = f"lnk_{now}_{hashlib.sha256((cid + link_to).encode()).hexdigest()[:6]}"
                conn.execute("INSERT INTO cell_links VALUES (?,?,?,?,?)", (lid, cid, link_to, "links_to", now))
            conn.commit()
            conn.close()
            self.send_json({"ok": True, "id": cid, "uri": uri})
            return

        if path == "/api/cells/move":
            cid = str(body.get("id") or "").strip()
            x = max(0, int(body.get("x") or 0))
            y = max(0, int(body.get("y") or 0))
            conn = get_db()
            conn.execute("UPDATE cells SET x=?, y=?, updated_at=? WHERE id=?", (x, y, now, cid))
            conn.commit()
            conn.close()
            self.send_json({"ok": True, "id": cid, "x": x, "y": y})
            return

        if path == "/api/fleet/runs":
            rid = f"run_{now}_{hashlib.sha256(str(body.get('node_name','x')).encode()).hexdigest()[:6]}"
            conn = get_db()
            conn.execute(
                "INSERT INTO fleet_runs VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",
                (
                    rid,
                    str(body.get("node_name") or "ephemeral-node"),
                    str(body.get("provider") or "Hetzner Cloud"),
                    str(body.get("arch") or "x86_64"),
                    str(body.get("runtime_kind") or "vm"),
                    str(body.get("status") or "PASS"),
                    float(body.get("live_boot_s") or 0),
                    float(body.get("install_s") or 0),
                    float(body.get("disk_boot_s") or 0),
                    int(body.get("ram_mb") or 0),
                    str(body.get("summary") or ""),
                    now,
                ),
            )
            conn.commit()
            conn.close()
            self.send_json({"ok": True, "id": rid})
            return

        if path == "/api/market/listings":
            title = str(body.get("title") or "").strip()
            cat = str(body.get("category") or "jobs").strip()
            seller = str(body.get("seller") or "Nairobi Builder").strip()
            loc = str(body.get("location") or "Nairobi, Kenya").strip()
            price = max(0, int(body.get("price_kes") or 0))
            desc = str(body.get("description") or "").strip()
            if not title:
                self.send_json({"ok": False, "error": "title_required"}, 400)
                return
            lid = f"lst_{now}_{hashlib.sha256(title.encode()).hexdigest()[:6]}"
            conn = get_db()
            conn.execute("INSERT INTO listings VALUES (?,?,?,?,?,?,?,?,?,?,?,?)", (lid, cat, title, seller, loc, price, 1.0, desc or title, str(body.get("url") or ""), "active", 0, now))
            conn.commit()
            conn.close()
            self.send_json({"ok": True, "id": lid})
            return

        if path == "/api/market/order":
            lid = str(body.get("listing_id") or "").strip()
            buyer = str(body.get("buyer") or "Nairobi Buyer").strip()
            conn = get_db()
            row = conn.execute("SELECT * FROM listings WHERE id=?", (lid,)).fetchone()
            if not row:
                conn.close()
                self.send_json({"ok": False, "error": "listing_not_found"}, 404)
                return
            amt = int(row["price_kes"])
            fee = int(round(amt * float(row["fee_pct"]) / 100.0))
            payout = max(0, amt - fee)
            oid = f"ord_{now}_{hashlib.sha256((lid + buyer).encode()).hexdigest()[:6]}"
            mpesa_ref = ""  # no payment provider is called here, so there is no receipt number to show
            conn.execute("INSERT INTO orders VALUES (?,?,?,?,?,?,?,?,?)", (oid, lid, buyer, mpesa_ref, amt, payout, fee, "recorded_unpaid", now))
            conn.execute("UPDATE listings SET orders_count = orders_count + 1 WHERE id=?", (lid,))
            conn.commit()
            conn.close()
            self.send_json({"ok": True, "order_id": oid, "status": "recorded_unpaid", "paid": False, "sample": lid in SAMPLE_LISTINGS, "mpesa_ref": mpesa_ref, "amount_kes": amt, "seller_payout_kes": payout, "network_fee_kes": fee})
            return

        if path == "/api/civic/verify":
            pid = str(body.get("project_id") or "").strip()
            note = str(body.get("note") or "No evidence attached").strip()
            conn = get_db()
            row = conn.execute("SELECT * FROM civic_projects WHERE id=?", (pid,)).fetchone()
            if not row:
                conn.close()
                self.send_json({"ok": False, "error": "project_not_found"}, 404)
                return
            new_ver = int(row["verifications"]) + 1
            new_hash = hashlib.sha256(f"{row['entry_hash']}|{pid}|{new_ver}|{note}|{now}".encode()).hexdigest()
            conn.execute("UPDATE civic_projects SET verifications=?, prev_hash=?, entry_hash=?, updated_at=? WHERE id=?", (new_ver, row["entry_hash"], new_hash, now, pid))
            conn.commit()
            conn.close()
            self.send_json({"ok": True, "project_id": pid, "sample": pid in SAMPLE_CIVIC, "verifications": new_ver - SAMPLE_CIVIC.get(pid, 0), "entry_hash": new_hash})
            return

        if path == "/api/factory/pair":
            uid = str(body.get("unit_id") or "").strip()
            pid = str(body.get("part_id") or "").strip()
            conn = get_db()
            u = conn.execute("SELECT * FROM factory_units WHERE id=?", (uid,)).fetchone()
            p = conn.execute("SELECT * FROM factory_parts WHERE id=?", (pid,)).fetchone()
            if not u or not p or int(p["qty"]) <= 0:
                conn.close()
                self.send_json({"ok": False, "error": "pair_unavailable"}, 400)
                return
            conn.execute("UPDATE factory_parts SET qty = qty - 1 WHERE id=?", (pid,))
            conn.execute("UPDATE factory_units SET status='paired_for_reassembly', needed_part='', updated_at=? WHERE id=?", (now, uid))
            conn.commit()
            conn.close()
            self.send_json({"ok": True, "unit_id": uid, "part_id": pid, "status": "paired_for_reassembly"})
            return

        if path in ("/v1/chat/completions", "/v1/completions", "/v1/embeddings", "/v1/diloco/round", "/v1/pod/power", "/v1/pod/register", "/v1/pod/deregister", "/v1/pod/prune", "/v1/pod/ring-test", "/v1/pod/federate", "/v1/pod/federation/prune", "/v1/pod/route"):
            ollama_host = os.environ.get("CE_OLLAMA_HOST", "127.0.0.1")
            if path in ("/v1/chat/completions", "/v1/completions") and not is_real_model_port(ollama_host, 8081, "llama-server"):
                self.send_json({"error": {"message": "No language model is attached to this server.", "type": "no_model"}}, 503)
                return
            try:
                raw_in = json.dumps(body).encode("utf-8")
                hdrs = {"Content-Type": "application/json"}
                if self.headers.get("Authorization") and not self.is_operator():
                    hdrs["Authorization"] = self.headers.get("Authorization")
                req = urllib.request.Request(
                    f"http://{ollama_host}:8081{path}",
                    data=raw_in,
                    headers=hdrs,
                    method="POST",
                )
                try:
                    with urllib.request.urlopen(req, timeout=15.0) as resp:
                        ctype = resp.headers.get("Content-Type", "application/json")
                        if "text/event-stream" in ctype.lower():
                            self.send_response(resp.status)
                            self.send_header("Content-Type", ctype)
                            self.send_header("Cache-Control", "no-cache")
                            self.send_header("Access-Control-Allow-Origin", "*")
                            self.send_header("Connection", "close")
                            self.end_headers()
                            while True:
                                chunk = resp.readline()
                                if not chunk:
                                    break
                                self.wfile.write(chunk)
                                self.wfile.flush()
                            self.close_connection = True
                            return
                        raw = resp.read()
                        self.send_response(resp.status)
                        self.send_header("Content-Type", ctype)
                        self.send_header("Access-Control-Allow-Origin", "*")
                        self.send_header("Content-Length", str(len(raw)))
                        self.end_headers()
                        self.wfile.write(raw)
                        return
                except urllib.error.HTTPError as he:
                    raw = he.read()
                    self.send_response(he.code)
                    self.send_header("Content-Type", he.headers.get("Content-Type", "application/json"))
                    self.send_header("Access-Control-Allow-Origin", "*")
                    self.send_header("Content-Length", str(len(raw)))
                    self.end_headers()
                    self.wfile.write(raw)
                    return
            except Exception as e:
                self.send_json({"ok": False, "error": f"pod_gateway_offline: {e}"}, 503)
                return

        if path == "/api/ai/chat":
            prompt_txt = str(body.get("prompt") or "")
            mode = str(body.get("mode") or "general")
            res = query_local_llm(prompt_txt, mode)
            # Ground local AI response with top offline Rust-embedded RAG passage when relevant!
            conn_rag = get_db()
            try:
                rag = eco.rag_search_docs(conn_rag, prompt_txt, 1)
                if rag.get("hits") and rag["hits"][0]["score"] >= 0.22:
                    top = rag["hits"][0]
                    res["rag_citation"] = {"title": top["title"], "pack": top["pack"], "score": top["score"], "embed_engine": rag["embed_engine"]}
                    res["reply"] = (
                        res.get("reply", "")
                        + f"\n\n[Offline RAG · {top['pack']} · {top['title']} (score={top['score']}, {rag['embed_engine']})]\n{top['content']}"
                    )
            except Exception:
                pass
            finally:
                conn_rag.close()
            # Core rule: ALL AI systems automatically route business/customer/site/deal requests to Foreman!
            if mode == "business" or foreman_router.is_business_intent(prompt_txt):
                conn = get_db()
                fm = eco.submit_foreman_intake(
                    conn,
                    {
                        "business_name": str(body.get("business_name") or f"Venture: {prompt_txt[:34]}"),
                        "founder_name": str(body.get("founder_name") or "ce-os User"),
                        "location": str(body.get("location") or "Nairobi, Kenya"),
                        "idea": prompt_txt,
                        "source_cell": "cell://nairobi/ai.local-agent",
                    },
                    DATA_DIR,
                )
                conn.close()
                res["routed_to_foreman"] = True
                res["foreman_ticket"] = fm
                res["reply"] = (
                    res.get("reply", "")
                    + f"\n\n[ROUTED TO FOREMAN -> {fm['foreman_lane']} | {fm['decision']}]\n"
                    + f"- Live Storefront Generated: /{fm['site_path']}\n"
                    + f"- Ticket ID: {fm['ticket_id']} | Starter Offer: KES {fm['starter_offer_kes']:,} (99% payout)"
                )
            else:
                res["routed_to_foreman"] = False
            self.send_json(res)
            return

        # --- Foreman Business Intake + Instant Storefront Site Generator ---
        if path == "/api/foreman/intake":
            conn = get_db()
            res = eco.submit_foreman_intake(conn, body, DATA_DIR)
            conn.close()
            self.send_json(res)
            return

        # --- Idea 1: trana.nairobi Goal -> Space + Auto-Foreman Route ---
        if path == "/api/trana/ask":
            goal = str(body.get("goal") or "").strip()
            owner = str(body.get("owner") or "Nairobi Citizen").strip()
            cat = str(body.get("category") or "business").strip()
            escrow = max(0, int(body.get("escrow_kes") or 0))
            if not goal:
                self.send_json({"ok": False, "error": "goal_required"}, 400)
                return
            slug = foreman_router.make_slug(goal, now)
            tid = f"trn_{now}_{hashlib.sha256(goal.encode()).hexdigest()[:6]}"
            conn = get_db()
            fm_ticket = None
            if cat == "business" or foreman_router.is_business_intent(goal):
                fm_ticket = eco.submit_foreman_intake(
                    conn, {"business_name": goal[:40], "founder_name": owner, "idea": goal, "source_cell": f"cell://nairobi/trana.{slug}"}, DATA_DIR
                )
            conn.execute(
                "INSERT INTO trana_spaces VALUES (?,?,?,?,?,?,?,?,?)",
                (tid, slug, goal, owner, cat, escrow, fm_ticket["ticket_id"] if fm_ticket else "", "active", now),
            )
            conn.commit()
            conn.close()
            self.send_json({"ok": True, "id": tid, "slug": slug, "routed_to_foreman": fm_ticket is not None, "foreman_ticket": fm_ticket})
            return

        # --- Idea 2: ALICE Overnight DiLoCo Round + Poison-Gate + M-Pesa Rewards ---
        if path == "/api/alice/round":
            conn = get_db()
            res = eco.submit_alice_overnight_round(conn, body)
            conn.close()
            self.send_json(res, 200 if res.get("ok") else 400)
            return

        # --- Idea 4: ALICE Speculative-Edge Draft + Rack Verify ---
        if path == "/api/speculative/infer":
            conn = get_db()
            res = eco.run_speculative_edge_infer(conn, body, DATA_DIR)
            conn.close()
            self.send_json(res)
            return

        # --- Idea 5: trana.apps Submit with Real html.review Security Gate ---
        if path == "/api/apps/submit":
            title = str(body.get("title") or "").strip()
            space = str(body.get("space_slug") or "nairobi-commerce").strip()
            author = str(body.get("author") or "Nairobi Dev").strip()
            price = max(0, int(body.get("price_kes") or 0))
            html_src = str(body.get("html") or "")
            rev = eco.review_mini_app_html(html_src)
            if not rev["passed"]:
                self.send_json({"ok": False, "error": "html_review_refused", "violations": rev["violations"]}, 400)
                return
            aid = f"app_{now}_{hashlib.sha256((title + author).encode()).hexdigest()[:6]}"
            conn = get_db()
            conn.execute(
                "INSERT INTO trana_mini_apps VALUES (?,?,?,?,?,?,?,?,?,?,?)",
                (aid, space, title or "Mini App", author, price, html_src, rev["csp"], "PASS", "0 security violations", 1, now),
            )
            conn.commit()
            conn.close()
            self.send_json({"ok": True, "id": aid, "app_path": f"apps/{aid}", "review": "PASS", "csp": rev["csp"]})
            return

        # --- Idea 7: Cross-Shop Federated Factory Part Transfer ---
        if path == "/api/factory/federation/match":
            chassis = str(body.get("chassis") or "ThinkPad T480")
            part = str(body.get("part_type") or "IPS-1080p-LCD")
            conn = get_db()
            row = conn.execute("SELECT * FROM federated_shops WHERE chassis=? AND part_type=? AND qty > 0 ORDER BY qty DESC LIMIT 1", (chassis, part)).fetchone()
            if not row:
                conn.close()
                self.send_json({"ok": False, "error": "no_federated_part_found"}, 404)
                return
            conn.execute("UPDATE federated_shops SET qty = qty - 1, teardown_clips = teardown_clips + 1 WHERE id=?", (row["id"],))
            conn.commit()
            conn.close()
            self.send_json({"ok": True, "matched_shop": row["shop_name"], "city": row["city"], "chassis": chassis, "part_type": part, "remaining_qty": row["qty"] - 1})
            return

        # --- Idea 8: Provision 20-Laptop School-in-a-Box Kit ---
        if path == "/api/schools/kits":
            sname = str(body.get("school_name") or "Nairobi Community STEM High").strip()
            county = str(body.get("county") or "Nairobi").strip()
            laptops = max(5, int(body.get("laptops") or 20))
            pooled = laptops * 16
            model = "DeepSeek-R1-671B-IQ2 / Qwen3-235B-A22B" if pooled >= 256 else "Qwen3-30B-A3B"
            kid = f"kit_{now}_{hashlib.sha256(sname.encode()).hexdigest()[:6]}"
            conn = get_db()
            conn.execute(
                "INSERT INTO school_kits VALUES (?,?,?,?,?,?,?,?,?,?)",
                (kid, sname, county, laptops, pooled, model, "Kiwix Wikipedia · Khan STEM · KCSE Past Papers · Offline Coding", "civ_school_01", "provisioned", now),
            )
            conn.commit()
            conn.close()
            self.send_json({"ok": True, "id": kid, "school_name": sname, "laptops": laptops, "pooled_ram_gb": pooled, "cluster_model": model})
            return

        # --- Idea 9: 1%-Fee Boda/Parcel/SGR Logistics Dispatch ---
        if path == "/api/logistics/dispatch":
            kind = str(body.get("kind") or "boda-parcel")
            orig = str(body.get("origin") or "CBD, Nairobi")
            dest = str(body.get("destination") or "Kilimani, Nairobi")
            fare = max(50, int(body.get("fare_kes") or 350))
            fee = max(1, int(round(fare * 0.01)))
            payout = fare - fee
            rider = str(body.get("rider_name") or "Verified Nairobi Co-op Rider")
            jid = f"log_{now}_{hashlib.sha256((orig + dest).encode()).hexdigest()[:6]}"
            qr_h = hashlib.sha256(f"{jid}|{orig}|{dest}|{fare}|{now}".encode()).hexdigest()[:16]
            conn = get_db()
            conn.execute(
                "INSERT INTO logistics_jobs VALUES (?,?,?,?,?,?,?,?,?,?,?)",
                (jid, kind, orig, dest, fare, payout, fee, rider, qr_h, "escrow_dispatched", now),
            )
            conn.commit()
            conn.close()
            self.send_json({"ok": True, "id": jid, "fare_kes": fare, "driver_payout_kes": payout, "network_fee_kes": fee, "qr_checkpoint_hash": qr_h})
            return

        # --- Idea 10: Global USD -> KES Compute Exchange Claim & Settle ---
        if path == "/api/rag/index":
            conn = get_db()
            res = eco.rag_index_doc(conn, body)
            conn.close()
            self.send_json(res, 200 if res.get("ok") else 400)
            return

        if path == "/api/rag/search":
            conn = get_db()
            res = eco.rag_search_docs(conn, str(body.get("query") or ""), int(body.get("top_k") or 3))
            conn.close()
            self.send_json(res)
            return

        if path == "/api/exchange/claim":
            bid = str(body.get("bounty_id") or "").strip()
            pod = str(body.get("pod_id") or "pod-nairobi-kilimani-01").strip()
            conn = get_db()
            row = conn.execute("SELECT * FROM compute_bounties WHERE id=?", (bid,)).fetchone()
            if not row:
                conn.close()
                self.send_json({"ok": False, "error": "bounty_not_found"}, 404)
                return
            owner_kes = int(round(int(row["payout_kes"]) * 0.95))
            conn.execute("UPDATE compute_bounties SET assigned_pod=?, proof_sha256=?, status='claimed_unpaid' WHERE id=?", (pod, "", bid))
            conn.commit()
            conn.close()
            self.send_json({"ok": True, "bounty_id": bid, "pod_id": pod, "pod_owner_payout_kes": owner_kes, "status": "claimed_unpaid", "sample": bid in SAMPLE_ROWS})
            return

        self.send_json({"ok": False, "error": "not_found"}, 404)


def main():
    global ADMIN_TOKEN
    ADMIN_TOKEN = load_admin_token()
    if not ADMIN_TOKEN:
        print("CE-OS: no operator token (CE_OS_ADMIN_TOKEN); operator POSTs are refused", flush=True)
    init_db()
    srv = http.server.ThreadingHTTPServer((HOST, PORT), CeOsHandler)
    print(f"CE-OS READY on http://{HOST}:{PORT} (boot_ms={int((time.time()-START_TS)*1000)})", flush=True)
    srv.serve_forever()


if __name__ == "__main__":
    main()
