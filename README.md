# `ce-os` — Open-Source Cell-Based Distributed AI Operating System & Laptop Datacenter

**Live Demo (Spatial Cell OS UI):** https://play.ce-net.com/play-api/os/

`ce-os` is a minimal, zero-dependency, **MIT-licensed Linux Operating System & Cell-Based UI** built to transform refurbished corporate laptops into:
1. **Personal Offline-First AI Workstations** (boots in **8s**, installs zero-touch in **22–36s**, uses **<210 MB RAM**, runs local LLMs + coding agents + Harmony DAW + Emberwild 3D with zero internet).
2. **Distributed 100 → 10,000 Laptop Datacenters (`datacenter/cluster_llm.py`)** (auto-discovers laptops on LAN, shards frontier MoE LLMs like **DeepSeek-R1 671B** & **Llama-4-Maverick 400B** via fault-tolerant Pipeline Parallelism, and trains sovereign open-weights models via **ALICE DiLoCo** with a Byzantine poison-gate).
3. **Open Economic & Anti-Corruption Infrastructure** (99% payout local marketplace for laptops, games, music, clothes, rides, logistics, jobs & schools + SHA-256 hash-chained civic budgets + `ce-parts-graph` micro-factory teardown/reassembly bench).

---

## Spatial Cell-Based OS UI
Every program, document, and service is a draggable, zoomable, linkable **Cell** persisted in SQLite (`state.store` model):
- `cell://nairobi/market.super` — Unified Marketplace (99% payout M-Pesa escrow)
- `cell://nairobi/ai.local-agent` — Offline Local LLM & CBC/KCSE Tutor
- `cell://nairobi/factory.bench` — Hardware Triage, QR Passport & Parts-Graph Auto-Matcher
- `cell://nairobi/civic.ledger` — SHA-256 Anti-Corruption Public Infrastructure Ledger
- `cell://nairobi/edu.schools` — 20-Laptop Offline School STEM Lab Hub
- `cell://nairobi/mesh.fleet` — Real Multi-Node Container / QEMU / Hetzner Fleet Test Matrix
- `cell://nairobi/dc.cluster-llm` — 100 → 10,000 Laptop Datacenter & ALICE LLM Swarm Planner
- `cell://global/apps.flagships` — Emberwild 3D (`play.ce-net.com`) & Harmony DAW (`music.ce-net.com`)
- **`+ Spawn Cell`** & **`⌘K` Search** — Create & wire new custom Cells on the fly!

## Quick Start (1 Command)
```bash
# Run Spatial Cell OS UI locally
python3 ce-os-ui/server.py
# -> Open http://127.0.0.1:8080

# Size a 100 or 10,000 laptop datacenter & biggest runnable open-weights LLM
python3 datacenter/cluster_llm.py plan 100 16
python3 datacenter/cluster_llm.py plan 10000 16

# Run 3-node Docker mesh & 5-node Datacenter Chaos + ALICE DiLoCo tests
bash bench/test-containers.sh
bash bench/test-datacenter-cluster.sh

# Build bootable x86_64 ISO & test on emulated old laptop (Live -> Install -> Cold Disk Boot)
bash iso/build-ce-os-iso.sh && bash bench/test-old-laptop-qemu.sh
```

## Documentation & Blueprints
- [Real Hardware, Container, QEMU & Ephemeral Hetzner Benchmarks](docs/QEMU-OLD-LAPTOP-BENCHMARK.md)
- [Nairobi Launch Trip, 100 → 10,000 Laptop Datacenter LLM Sizing & 10 Agentic / Trana / ALICE Ideas](docs/KENYA-TRIP-DATACENTER-AND-10-IDEAS.md)
- [Nairobi Open-Source Container-to-Community Laptop Factory Plan](docs/NAIROBI-CIVILIZATION-PLAN.md)

## License
MIT — fork, flash, cluster, and build freely.
