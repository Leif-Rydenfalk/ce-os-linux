# ce-os (Linux Distributed AI OS — Nairobi Open-Source Edition)

Open-source, lightweight, offline-first **Distributed AI Operating System** designed to turn refurbished US corporate laptops (ThinkPad T480/T14, Dell Latitude 5400/7400, HP EliteBook 840) into instant AI workstations, learning hubs, creator studios, and economic mesh nodes for Nairobi and East Africa.

## What Ships Inside `ce-os`
- **Distributed `ce-os` Desktop UI (`ce-os-ui/`):** Zero-dependency Python 3 + SQLite OS daemon booting in <1s and using <25 MB RAM on old 4GB+ laptops.
- **Unified Local-First Marketplace (99% to Creators, Merchants & Drivers):**
  - **AI Laptops** (`ce-factory` refurbished ThinkPad/Dell/HP with signed QR Hardware Passports)
  - **Games** ([Emberwild](https://github.com/Leif-Rydenfalk/emberwild) · [play.ce-net.com](https://play.ce-net.com/))
  - **Music & Beats** ([Harmony DAW](https://github.com/Leif-Rydenfalk/harmony) · [music.ce-net.com](https://music.ce-net.com/))
  - **Clothes & Local Goods**, **Rides & Container Logistics**, **Jobs & Bounties**, and **School AI Labs** with M-Pesa escrow flows.
- **Local AI Agent & Offline Tutor:** Automatically connects to local Ollama / `llama.cpp` (`Qwen2.5-Coder-7B`, `DeepSeek-R1-Distill-7B`) or campus LAN `alice-mesh` pools, with instant offline fallback.
- **Anti-Corruption Public Infrastructure Ledger:** SHA-256 hash-chained budget & milestone verification ledger where citizens verify roads, schools, boreholes, and clinic medicine stock.
- **Scalable Micro-Factory Bench OS (`installer/`):**
  - `ce-triage.sh`: 3-second automated hardware diagnostics + SHA-256 Hardware Passport.
  - `ce-install.sh`: Zero-touch disk partition, ext4 format, rootfs copy, and standalone MBR bootloader install.
  - `ce-parts-graph`: Live spare-parts harvesting & automatic donor-to-broken-laptop pairing.
- **Masterplan:** See [docs/NAIROBI-CIVILIZATION-PLAN.md](docs/NAIROBI-CIVILIZATION-PLAN.md).

## Build & Benchmark on an Emulated Old Laptop (QEMU x86_64)
```bash
# 1. Build bootable ISO + PXE initramfs (on x86_64 Linux with Docker + grub-mkrescue)
bash iso/build-ce-os-iso.sh

# 2. Boot Live USB/PXE -> Auto-Triage -> Zero-Touch Install -> Cold Boot from Installed Disk
bash bench/test-old-laptop-qemu.sh
```

## Run the `ce-os` Desktop UI Locally (Any Mac/Linux)
```bash
python3 ce-os-ui/server.py
# Open http://127.0.0.1:8080/
```

## License
MIT License ([LICENSE](LICENSE)). Fork, install, refurbish, build micro-factories, and ship.
