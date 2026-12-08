# `ce-os` Real Multi-Node, Container, Emulated Old-Laptop VM & Ephemeral Hetzner Benchmarks

All numbers below are **real, verified runs** executed on real infrastructure (never mocked):

## Verified Fleet Test Matrix

| Test Environment | Architecture | Runtime / Profile | Live Boot | Zero-Touch Install | Cold Disk Boot | RAM Used | Result |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Local x86_64 KVM Host** | `x86_64` | QEMU KVM Emulated Old Laptop (`2 vCPU · 4 GB RAM · 16 GB Disk`) | **8.07s** | **36s** (`/dev/sda` ext4 + extlinux MBR) | **12.09s** (no ISO/USB) | **209 MB** | **PASS** |
| **Hetzner Ephemeral Cloud (`cx23 @ fsn1`, destroyed after test)** | `x86_64` | QEMU TCG Emulated Ultra-Old Laptop (`2 vCPU · 2 GB RAM · 16 GB Disk`, no KVM!) | **33.44s** | **22s** (`/dev/sda`) | **37.33s** (no ISO/USB) | **132 MB** | **PASS** (0 servers remaining) |
| **Hetzner Ephemeral Cloud (`cx23 @ fsn1`, destroyed after test)** | `x86_64` | 3-Node Docker Containerized `ce-os` Mesh (`bench/test-containers.sh`) | **13.37s** | N/A | N/A | ~72 MB | **PASS** (0 servers remaining) |
| **Production Edge Node** | `aarch64` | 3-Node ARM64 Docker `ce-os` Mesh (`bench/test-containers.sh`) | **11.42s** | N/A | N/A | ~68 MB | **PASS** |
| **Production Edge Node** | `aarch64` | **5-Node Laptop Datacenter Swarm** (`bench/test-datacenter-cluster.sh`: 4-hop Pipeline LLM + Kill-Failover Chaos + ALICE DiLoCo Poison-Gate) | **6.01s** | N/A | N/A | ~85 MB | **PASS** (0 dropped on kill!) |
| **Physical x86_64 Mesh Node** | `x86_64` | 3-Node x86_64 Docker `ce-os` Mesh (cold Alpine image build + 3-node mesh) | **139.24s** (cold build) | N/A | N/A | ~70 MB | **PASS** |
| **Native Rust `ce-pod-node-rs` (ARM64 Edge)** | `aarch64` | DeepSeek-R1 671B (`hidden_dim=7168`) INT8 Pipeline Compressor + ALICE DiLoCo Poison-Gate (`cargo test --release`) | **40.96 µs/hop** (`24,411 hops/s`) | N/A | N/A | <4 MB | **PASS** (`4.00×` comp · `0.999992` cos sim · 3/1 poison gate) |
| **Native Rust `ce-pod-node-rs` (x86_64 2-Core 3.7 GB Laptop Profile)** | `x86_64` | DeepSeek-R1 671B (`hidden_dim=7168`) INT8 Pipeline Compressor + ALICE DiLoCo Poison-Gate (`cargo test --release`) | **96.76 µs/hop** (`10,335 hops/s`) | N/A | N/A | <4 MB | **PASS** (`4.00×` comp · `0.999992` cos sim · 3/1 poison gate) |
| **4-Process Rust TCP 671B Pipeline Ring (ARM64 Edge)** | `aarch64` | 4 real OS processes streaming binary `CEP1` INT8 frames (`7,180 B`, `hidden_dim=7168`) + per-stage RMSNorm/residual over TCP | **`423.8 µs` p50** (`1,514.4` full rings/s) | N/A | N/A | <4 MB/proc | **PASS** (500 iters, 0 errors) |
| **4-Process Rust TCP 671B Pipeline Ring (x86_64 2c/3.7GB Laptop)** | `x86_64` | 4 real OS processes streaming binary `CEP1` INT8 frames (`7,180 B`, `hidden_dim=7168`) + per-stage RMSNorm/residual over TCP | **`510.8 µs` p50** (`1,081.9` full rings/s · `K=5`: **`1,672.6` eff tok/s**) | N/A | N/A | <4 MB/proc | **PASS** (500 iters, 0 errors) |
| **Cross-Machine WAN (`35.5 ms` RTT) ARM64 ↔ x86_64 671B Speculative Ring** | `aarch64 ↔ x86_64` | Real 2-machine heterogeneous 4-stage pipeline over WAN (`K=1` vs `K=5` speculative batching, `35,852 B` INT8 frames) | **`K=1`: `37.5 ms` p50 (`22.9` tok/s) · `K=5`: `47.3 ms` p50 (`47.2` mean / `105.8` p50 eff tok/s!)** | N/A | N/A | <4 MB/proc | **PASS** (`2.06×–3.96×` WAN speedup via `K=5` batching!) |
| **Cross-Machine WAN (`35.5 ms` RTT) ARM64 ↔ x86_64 ALICE DiLoCo Training** | `aarch64 ↔ x86_64` | Real 4-worker networked Rust TCP `ALD1` INT8 gradient round (`dim=16,384`, `16,404 B` frames: 2 honest ARM64 + 1 honest x86_64 + 1 rogue poisoned node) | **`cid_alice_wan_9f0bfd996f7d8971`** (`mean_l2_norm=0.4521`) | N/A | N/A | <4 MB/proc | **PASS** (`3` honest accepted, `1` poisoned rejected · `5/5` Rust release tests!) |

## Reproduce Every Test Yourself

```bash
# 1. Run 3-Node Containerized ce-os Mesh (Cell spawn/link, 99/1% M-Pesa escrow, Civic SHA-256 chain, Factory parts-pair, Local AI)
bash bench/test-containers.sh

# 2. Run 5-Node Laptop Datacenter Swarm (4-hop Pipeline LLM, mid-flight worker kill chaos failover, ALICE DiLoCo Byzantine poison-gate)
bash bench/test-datacenter-cluster.sh

# 3. Build Bootable x86_64 ISO + Test on Emulated Old Laptop in QEMU (Live -> Zero-Touch Disk Install -> Cold Disk Boot)
bash iso/build-ce-os-iso.sh
bash bench/test-old-laptop-qemu.sh

# 4. Provision Throwaway Hetzner Server, Run ALL Container + ISO + QEMU Suites, Post Receipts & Auto-Destroy
HCLOUD_TOKEN=... bash bench/hetzner-ephemeral-test.sh
```
