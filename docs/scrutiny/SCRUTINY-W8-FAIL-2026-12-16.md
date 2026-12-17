# Independent Adversarial Re-Scrutiny Report — `w8` (commit `77af457`)

- **Scrutinizer:** `scrutinizer-ce-os-w8-opus` (Claude Opus 5.5 via `agy`, 2026-12-16 04:11 UTC)
- **Verdict:** **FAIL**
- **Score:** **48 / 100** (up from 32; D5 & D6 essentially fixed, D1 regressed, D2/D3/D4/D7 still exploitable)
- **would_client_cancel:** **true**
- **Exploit scripts & proof:** `/home/asdfghj/.gemini/antigravity-cli/brain/94c2f8f0-34d1-48e1-b81e-a08b2ef5c113/scratch/` (`exploit_mesh.py`, `exploit_econ.py`, `exploit_resil.py`, `exploit_preflash_O.py`)

## Required Fixes (ALL 6 items must pass before fresh re-scrutiny)

1. **D1 WIRING REGRESSION — INSTALLER BRICK (`iso/build-ce-os-iso.sh`, `installer/ce-install.sh:35-36`, `usb-deploy/install-defab-stack.sh`):**
   - `ce-install.sh` (`set -eu`) calls `install-defab-stack.sh` (`#!/usr/bin/env bash`) inside Alpine 3.20 rootfs which has **NO `bash`, NO `systemctl`, NO `python3-cryptography`** -> exits `127` BEFORE copying `vmlinuz`/bootloader (bricks internal-drive install!).
   - `iso/build-ce-os-iso.sh` `cp -a`s untracked dirs (`datacenter/`, `laptop/ce_laptop_setup.py`, `foreman_bridge/`, `pods/`, `cells/`, `pxe/`), aborting clean checkouts under `set -euo pipefail`.
   - **Fix:** Rewrite `usb-deploy/install-defab-stack.sh` to strict POSIX `#!/bin/sh` (zero `bash`isms, zero hard `systemctl` requirement when not running systemd, verify cleanly with `sh -n` and inside `alpine:3.20` or POSIX `sh`!), guard optional dirs in `iso/build-ce-os-iso.sh` so a clean `git archive` checkout never aborts, and test `install-defab-stack.sh` under POSIX `sh` (`dash`/`ash`) + verify `ce-install.sh` cannot abort before bootloader!
2. **D2 CROSS-INSTANCE REVOCATION & AUDIT FORK (`app-mesh/app_cap_mesh.py:400,448-469,589`):**
   - Broker only loads `revocations.json` and `audit.jsonl` in `__init__`, so a second broker process revoking `g1` is ignored by a running broker, and the running broker overwrites `revocations.json` (losing `g1` revocation) and forks `audit.jsonl` (causing `Corrupted audit chain` crash loop).
   - **Fix:** Under `fcntl.flock`, ALWAYS reload `revocations.json` (merge before atomic write) and tail/refresh `audit.jsonl` head `seq`/`hash` before verifying or appending! Add a multi-instance test proving Broker B revokes `g1` -> Broker A immediately rejects `g3` and revoking `g2` in Broker A preserves `g1` revocation AND keeps a valid linear `audit.jsonl`.
3. **D3 ECONOMY SERVER PoP REPLAY & STALE REVOCATION (`economy-cell/server.py`, `ledger.py` `CeIamAuthorizer`):**
   - No replay protection on `ce-pop-v1` (replaying `POST /ops/mint {amount:500}` 5x -> `[200,200,200,200,200]`, balance 2500; same for `/ops/payout/approve`!).
   - Server reads `broker.revoked_entries` snapshot from startup and never refreshes revocations.
   - **Fix:** Maintain a durable (locked) `ce-pop-v1` replay cache keyed by `(sig / request_hash / nonce)` with TTL > PoP window so replaying ANY signed POST returns `409 Conflict` / `401`, and reload broker revocations on every auth check (under flock)! Add live HTTP replay + live revocation tests.
4. **D4 MULTI-INSTANCE LEDGER DOUBLE-SPEND & CHAIN INTEGRITY (`economy-cell/ledger.py:244-368`):**
   - Two `ComputeEconomyLedger` instances sharing one `journal_path` both settle the same attested receipt (no double-spend error) and corrupt `seq`/`prev` on restart.
   - Unkeyed SHA-256 chain allows truncation rollback or forged row append.
   - **Fix:** Hold `flock` around a full check-reload-mutate-append-fsync cycle (refreshing in-memory state from any new journal entries appended by other instances before validating!), AND Ed25519-sign each journal row + anchor head signature/seq in a signed checkpoint file so truncation/forged append fails `verify_integrity`! Add multi-instance double-spend + truncation + forged-append tests.
5. **D7 `safe_to_flash` FAIL-OPEN (`app-mesh/verify_50_laptops.py:65,87-89`, `usb-deploy/one-boot-verify.py:103-128`):**
   - Bare `assert` is stripped under `python3 -O`!
   - `vmlinuz` is only verified if declared in manifest; absent `initrd` declared in manifest is silently skipped; `--skip-preflash` still emits `all_green=true`.
   - **Fix:** Replace bare `assert` with explicit `if not ...: raise RuntimeError(...)` (tested under `python3 -O`!), require `vmlinuz` hash verification AND fail if any manifest-declared file (`initrd`, `squashfs`, `vmlinuz`) is missing or mismatched, and set `all_green=false` (or `"partial_skipped_preflash": true`, never `all_green: true`) when `--skip-preflash` is used!
6. **D6-RESIDUAL (`usb-deploy/build13-fixes/laptop_resilience.py:389` & `stranger_runner.py`):**
   - Wrap `url.port` access inside `try/except ValueError` so invalid ports (`:99999`, `:abc`) fall back cleanly to mesh clock instead of crashing.
   - Do not hardcode `live_box_run_policy_gate_enforced=True` when `strangers=true` and `Start` fails.

Do NOT launch QEMU while `macbook:codex-raw` runs Build 13. When ALL 6 items are fixed, verified against the exploit scripts (including `python3 -O` and POSIX `sh`), and committed cleanly, ping `ruler-neon` for fresh independent re-scrutiny.
