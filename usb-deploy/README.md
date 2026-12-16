# Defab 50-Laptop One-Boot USB-C Deployment, App-Mesh & `.cell` Economy Pack (w8 Hardened)

Prepared by `ce-os-usbc-neon` (`work.queue` `w5` + scrutiny rework `w8`) in coordination with `macbook:codex-raw`.

## 1. Wiring (`usb-deploy/install-defab-stack.sh`)
- Wired into `iso/build-ce-os-iso.sh`, `installer/ce-install.sh`, and `laptop/flash-raw-laptop.sh`.
- Installs Build 13 systemd user drop-ins (`defab-inference.service.d/ordering.conf`, `xfconfd.service.d/xdg-env.conf`) and `ce-economy-ledger.service` (capability-gated `economy-cell/server.py` on loopback `127.0.0.1:18945`), supporting both `--root <staging-rootfs>` for image builds and live laptop sessions.

## 2. Pre-Flash & Trial Verifier (`usb-deploy/one-boot-verify.py`)
- Verifies all 5 `*.squashfs` layers, `grub.cfg`, `vmlinuz` SHA-256 (fail-closed when missing or mismatched), optional `initrd.img`, zero leaked keys, and honestly surfaces `manifest_desktop_boot_verified` / `manifest_production_ready` (with `--require-production-ready` strict mode).

```bash
python3 usb-deploy/one-boot-verify.py preflash \
  --release-dir out/b8e4/uefi-twelve \
  --manifest out/b8e4/desktop-12a/bench/mesh-vm/production/uefi-twelve.json \
  --vmlinuz out/b8e4/desktop-12a/vmlinuz
```

## 3. Build 13 Resilience Fix Pack (`usb-deploy/build13-fixes/`)
- `AsyncModelMonitor` holds `self._lock` across all `compute-result.json` writes (no TOCTOU overwrite), polls `llama-server /health` retrying HTTP 503 with exponential backoff, never blocks enrollment.
- `probe_compute_job()` retries cold-boot `compute.job HealthOp` + `Run` verifying `sandbox == "bwrap+scope"`.
- `fetch_clock_with_mesh_fallback()` safely handles hostname URLs without `AddressValueError`, tries LAN HTTP `/clock/<nonce>` first, and falls back to signed CE-Net mesh clock (`defab.clock.v1`) with pinned `office.pem` verification + 5s RTT bound.

## 4. App-Level `ce-net` Capability Mesh & Isolated Stranger-App Runner (`app-mesh/`)
- `app_cap_mesh.py`: Real `ce-iam` Ed25519 grants + bound `ce-pop-v1`, strictly fail-closed on `authorized is True`, cryptographic full-chain `(issuer, nonce)` revocation decoded directly from the signed token (`ce-iam policy inspect --json`, immune to N-level attenuation & stripped caller dicts), and durable locked `revocations.json` + `audit.jsonl` surviving restarts.
- `stranger_runner.py`: Honestly reports live `box.run` pre-execution `PolicyRefused` when `strangers=false`, executes real CES-4 WASM modules (`good`, `off_contract`, `forbidden_import`, `mem_bomb`, `native_elf`) in Node.js V8 WebAssembly with zero imports `{}`, and runs 5 live adversarial escape probes against `compute.job` (`bwrap+scope`).

## 5. Runnable `.cell` Finance / Economy Ledger (`economy-cell/`)
- Fail-closed default authorizer (`deny-all`), real `CeIamAuthorizer`, dual-Ed25519 receipts (`worker_sig` + independent host/runtime `attester_sig`, self-attestation refused), `RLock` + `fcntl.flock` + `fsync` durable JSONL journal with full hash-chain replay & verification on startup, and runnable HTTP/JSON-RPC service (`economy-cell/server.py`).

## 6. Run Full Verification Suite
```bash
python3 -m unittest discover -s usb-deploy/build13-fixes -v
python3 -m unittest discover -s usb-deploy -p "test_*.py" -v
python3 -m unittest discover -s app-mesh -v
python3 -m unittest discover -s economy-cell -v
python3 app-mesh/verify_50_laptops.py \
  --release-dir out/b8e4/uefi-twelve \
  --manifest out/b8e4/desktop-12a/bench/mesh-vm/production/uefi-twelve.json \
  --vmlinuz out/b8e4/desktop-12a/vmlinuz
```
