# `ce-os` — Open-Source Cell-Based Distributed AI Operating System & Laptop Datacenter

**Live Demo (Spatial Cell OS UI):** https://play.ce-net.com/play-api/os/

`ce-os` is a minimal, zero-dependency, **MIT-licensed Linux Operating System & Cell-Based UI** built to transform refurbished corporate laptops into:
1. **Personal Offline-First AI Workstations** (boots in **8s**, installs zero-touch in **22–36s**, uses **<210 MB RAM**, runs local LLMs + coding agents + Harmony DAW + Emberwild 3D with zero internet).
2. **Distributed 100 → 10,000 Laptop Datacenters (`datacenter/cluster_llm.py`)** (auto-discovers laptops on LAN, shards frontier MoE LLMs like **DeepSeek-R1 671B** & **Llama-4-Maverick 400B** via fault-tolerant Pipeline Parallelism, and trains sovereign open-weights models via **ALICE DiLoCo** with a Byzantine poison-gate).
3. **Open Economic & Anti-Corruption Infrastructure** (local marketplace in development, not open for real payments: laptops, games, music, clothes, rides, logistics, jobs & schools + SHA-256 hash-chained civic budgets + `ce-parts-graph` micro-factory teardown/reassembly bench).

---

## Spatial Cell-Based OS UI
Every program, document, and service is a draggable, zoomable, linkable **Cell** persisted in SQLite (`state.store` model):
- `cell://nairobi/market.super` — Unified Marketplace (M-Pesa escrow in development, not open for real payments)
- `cell://nairobi/ai.local-agent` — Offline Local LLM & CBC/KCSE Tutor
- `cell://nairobi/factory.bench` — Hardware Triage, QR Passport & Parts-Graph Auto-Matcher
- `cell://nairobi/civic.ledger` — SHA-256 Anti-Corruption Public Infrastructure Ledger
- `cell://nairobi/edu.schools` — 20-Laptop Offline School STEM Lab Hub
- `cell://nairobi/mesh.fleet` — Real Multi-Node Container / QEMU / Hetzner Fleet Test Matrix
- `cell://nairobi/dc.cluster-llm` — 100 → 10,000 Laptop Datacenter & ALICE LLM Swarm Planner
- `cell://nairobi/foreman.intake` — Universal Foreman Business Intake, Instant Live Storefront Site Generator (`/sites/<slug>`) & Deal-Closing Router (all AI systems auto-route business requests!)
- `cell://nairobi/pods.solar-dc` — Zero-UPS 100-Laptop Solar Micro-Datacenter Pod Controller + OpenSCAD 3D CAD (`pods/solar_pod_100.scad`) + KPLC Blackout Battery Ride-Through
- `cell://nairobi/trana.ecosystem` — `trana.nairobi` Goals, `trana.apps` Zero-Tax `html.review` Sandboxed App Store, ALICE Rewards, Civic Auditor, Federated Micro-Factory, Boda Logistics & Global Compute Exchange
- `cell://global/apps.flagships` — Emberwild 3D (`play.ce-net.com`) & Harmony DAW (`music.ce-net.com`)
- **`+ Spawn Cell`** & **`⌘K` Search** — Create & wire new custom Cells on the fly!

## Quick Start (1 Command)
```bash
# Run Spatial Cell OS UI locally
python3 ce-os-ui/server.py
# -> Open http://127.0.0.1:8080

# Profile a raw refurbished laptop & auto-select offline LLM tier + Foreman binding
python3 laptop/ce_laptop_setup.py
# Or 1-command full raw laptop setup (systemd + Foreman uplink + Hardware Passport)
bash laptop/flash-raw-laptop.sh

# Build & benchmark the zero-dependency Rust Solar Pod runtime (INT8 671B pipeline + OpenAI :8081 gateway + TCP ALICE DiLoCo)
cargo test --manifest-path pods/ce-pod-node-rs/Cargo.toml --release
cargo run --manifest-path pods/ce-pod-node-rs/Cargo.toml --release -- all
# Expose OpenAI-compatible /v1/chat/completions on :8081 (auto-discovered by ce-os Local AI Cell!)
cargo run --manifest-path pods/ce-pod-node-rs/Cargo.toml --release -- openai-gateway 127.0.0.1:8081 local 5

# Join any refurbished laptop to a Nairobi Solar Pod coordinator & TCP pipeline ring in 1 command
bash laptop/join-pod.sh http://<pod-coordinator-ip>:8090

# Launch the 24-port Nairobi Micro-Factory PXE flashing server (zero USB sticks!)
bash pxe/start-pxe-bench.sh --check
sudo IFACE=eth0 bash pxe/start-pxe-bench.sh

# Generate & launch a real distributed llama.cpp-rpc cluster across 36/100/1,000 laptops
bash datacenter/launch-llamacpp-pod.sh --dry-run 36 /opt/ce-os/models/DeepSeek-R1-671B-Q4_K_M.gguf

# Benchmark 100 vs 1,000 laptop datacenter LLM inference & Kenya-MoE distributed training
python3 pods/pod_controller.py 100 2
python3 pods/pod_controller.py 1000 10

# Run full mesh tests (3-node containers, 5-node datacenter chaos + ALICE, and all 10 ideas + Foreman)
bash bench/test-containers.sh
bash bench/test-datacenter-cluster.sh
bash bench/test-ecosystem-mesh.sh

# Build bootable x86_64 ISO & test on emulated old laptop (Live -> Install -> Cold Disk Boot)
bash iso/build-ce-os-iso.sh && bash bench/test-old-laptop-qemu.sh
```

## Documentation, CAD & Blueprints
- [100-Laptop vs 1,000-Laptop Datacenter Performance, Efficiency & Training Kenya's Biggest LLM](docs/LAPTOP-DATACENTER-PERFORMANCE-AND-KENYA-LLM.md)
- [Parametric 100-Laptop Zero-UPS Solar Micro-Datacenter Pod 3D CAD (OpenSCAD)](pods/solar_pod_100.scad)
- [Nairobi 100-Laptop Solar Pod Bill of Materials & Direct-DC Wiring Spec](pods/SOLAR-POD-BOM-AND-WIRING.md)
- [Real Hardware, Container, QEMU & Ephemeral Hetzner Benchmarks](docs/QEMU-OLD-LAPTOP-BENCHMARK.md)
- [Nairobi Launch Trip, 100 → 10,000 Laptop Datacenter LLM Sizing & 10 Agentic / Trana / ALICE Ideas](docs/KENYA-TRIP-DATACENTER-AND-10-IDEAS.md)
- [Nairobi Open-Source Container-to-Community Laptop Factory Plan](docs/NAIROBI-CIVILIZATION-PLAN.md)

## License
MIT — fork, flash, cluster, and build freely.
