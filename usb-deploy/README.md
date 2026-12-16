# Defab 50-Laptop One-Boot USB-C Deployment, App-Mesh & `.cell` Economy Pack

Prepared by `ce-os-usbc-neon` (`work.queue` task `w5`) in coordination with `macbook:codex-raw`.

## 1. Build 11/12 Root-Cause Audit (Verified on `out/b8e4/desktop-11d` & `desktop-12a`)

- **XFCE Failsafe Crash (Build 11d -> Fixed in Build 12a):**
  - Build 11d (`out/b8e4/desktop-11d/desktop1.ppm`) halted on *"Unable to load a failsafe session: xfconfd isn't running"*.
  - Build 12a (`out/b8e4/desktop-12a/login1.log`) brought up `lightdm-autologin` and **all 5 XFCE components** (`xfce4-session`, `xfce4-panel`, `xfwm4`, `xfdesktop`, `xfconfd`) plus `ce`, `ce-door`, `llama-server`, `defab-power`, and persistent Ed25519 identity `b0b223f93b41...`.
  - Build 12a exited before Boot 2 solely because `foreman-ops-1` crossed its PSI guard (`4267304 KiB available, full memory pressure 10.31%`).
- **Remaining 3 Build 12->13 Fixes (in `usb-deploy/build13-fixes/`):**
  1. **`model_check` 503 / 8s timeout (`laptop_resilience.py`):** Polls `GET http://127.0.0.1:19653/health` retrying HTTP 503 ("Loading model") and connection refused with bounded exponential backoff in a background thread (`AsyncModelMonitor`). Never blocks `compute.job` or CE-Net enrollment, atomically merges verified token output into `compute-result.json`, and never regresses a completed result on transient errors.
  2. **`compute.job` cold-boot race (`laptop_resilience.py` + `defab-inference-ordering.conf`):** Orders `defab-inference.service` `After=ce-node.service ce-door.service` and probes `compute.job HealthOp` + `Run` with bounded retries verifying `sandbox == "bwrap+scope"` and exact SHA-256 output.
  3. **Clock & XFCE hardening (`laptop_resilience.py` + `xfce-ready.conf`):** Adds signed CE-Net mesh clock fallback (`defab.clock.v1`) after NTP and LAN `:18639/clock/<nonce>` with pinned `office.pem` verification + 5s RTT bound; exports `XDG_CONFIG_DIRS=/etc/xdg` to `xfconfd.service`.

## 2. Pre-Flash & Post-Boot Verification (`usb-deploy/one-boot-verify.py`)

```bash
# Verify all 5 squashfs SHA-256 digests and zero leaked keys before touching the SanDisk stick:
python3 usb-deploy/one-boot-verify.py preflash \
  --release-dir out/b8e4/uefi-twelve \
  --manifest out/b8e4/desktop-12a/bench/mesh-vm/production/uefi-twelve.json

# Audit any installed desktop trial directory:
python3 usb-deploy/one-boot-verify.py audit-trial --trial-dir out/b8e4/desktop-12a
```

## 3. App-Level `ce-net` Capability Mesh & Isolated Stranger-App Runner (`app-mesh/`)

- **`app-mesh/app_cap_mesh.py`:** "Tailscale for individual applications" — mints per-app Ed25519 `ce-iam` capability grants scoped to exact `--action <app>:<op>`, `--resource <laptop_node_id>`, `--allowed-port`, `--max-cpu`, `--max-mem-mb`, `--max-credits`, `--expires-in`, and `--nonce`, verified fail-closed with bound `ce-pop-v1` Proof-of-Possession (`ce-iam sign` / `ce-iam verify --pop-bound`), monotonic attenuation, cascading parent->child revocation, and a SHA-256 hash-chained audit trail.
- **`app-mesh/stranger_runner.py`:** Pure-Python CES-4 WebAssembly image builder (`memory`, `alloc`, `call`) + live `box.run`/`box.policy` fail-closed verifier (verifying `PolicyRefused` when `strangers=false` and native ELF refusal) + live `compute.job` (`bwrap+scope`) 5-probe adversarial escape suite (valid SHA-256 shard, host `$HOME` denied, `/etc/shadow` denied, outbound network denied, infinite spin killed).

## 4. `.cell` Finance & Compute Economy Ledger (`economy-cell/`)

- Double-entry capability-gated ledger (`.cell/CELL.md`, `.cell/dna.json`, `ledger.py`) settling signed work receipts with mandatory isolation proof (`W`/`I2`/`I3`/`bwrap+scope`), canonical SHA-256 anti-replay/double-spend protection, 85%/15% worker/commons split + unused escrow refund, SLA slash/refund, explicit `economy.payout:approve` human-approver gate for M-Pesa/fiat payouts, and SHA-256 hash-chain + conservation verification.

## 5. Run Full Verification Suite

```bash
python3 -m unittest discover -s usb-deploy/build13-fixes -v
python3 -m unittest discover -s app-mesh -v
python3 -m unittest discover -s economy-cell -v
python3 app-mesh/verify_50_laptops.py
```
