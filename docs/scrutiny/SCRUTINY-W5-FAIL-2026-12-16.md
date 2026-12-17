# Independent Adversarial Scrutiny Report — `w5` (commit `901cda8`)

- **Scrutinizer:** `scrutinizer-ce-os-w5` (independent `agy` session, 2026-12-16 03:51 UTC)
- **Verdict:** **FAIL**
- **Score:** **32 / 100**
- **would_client_cancel:** **true**

## Required Fixes (ALL 7 defects must be resolved before re-scrutiny)

1. **UNWIRED_DELIVERABLES:** Zero files in `usb-deploy/`, `app-mesh/`, or `economy-cell/` are wired into any ISO/OS build script, systemd image installer, `laptop/` service, or `ce-door` cell runtime (standalone scripts only). Wire them cleanly (without colliding with `macbook:codex-raw`'s active Build 13 files).
2. **SECURITY_REVOCATION_BYPASS (`app-mesh/app_cap_mesh.py:187-188,366-370`):**
   - `verify_grant()` passes `--no-revocation-check` by default and checks an in-memory Python set against caller-supplied grant dict keys (`nonce`, `parent_nonce`).
   - Proven exploits: (a) 3-level attenuation (`g1->g2->g3`) bypasses parent `g1` revocation; (b) stripping `nonce`/`parent_nonce` from the grant dict bypasses revocation completely; (c) revocation set & audit chain are volatile in-memory only.
   - Line 205 checks `payload.get("allowed", payload.get("ok", True))` while real `ce-iam` returns `{"authorized": true}`, failing open if exit=0 with `authorized=false`.
   - **Fix:** Fail closed on `authorized != true`, verify full chain ancestry cryptographically from signed token (never trust caller dict keys), persist revocation list + audit chain to disk, and add adversarial tests proving 3-level revocation, stripped-dict rejection, and fail-closed `authorized=false`.
3. **FAKE_CELL_AND_FAIL_OPEN_AUTH (`economy-cell/ledger.py:46-54,94,109-113`):**
   - `CELL.md`/`dna.json` claim a `ce-iam` capability-gated `.cell` service with Ed25519 receipts, but there is no cell listener and zero `ce-iam` integration.
   - Default `authorizer=None` silently disables all auth (`default-authorizer-ambient-mint=1000000`).
   - Receipts use symmetric HMAC-SHA256 with random keys unrelated to Ed25519 node IDs, and isolation/metering fields are worker self-attested.
   - **Fix:** Fail closed when no authorizer is supplied (NEVER default to allow-all), verify real Ed25519 signatures bound to node keys + real `ce-iam` capability checks, and clearly distinguish/attest host-verified isolation receipts vs worker claims (plus provide an honest runnable cell server or update `CELL.md` to match reality with zero exaggeration).
4. **PERSISTENCE_AND_CONCURRENCY_BUGS (`economy-cell/ledger.py:96,123-141`):**
   - `ComputeEconomyLedger` never reloads `journal_path` on `__init__` (`restart-balance-after-reload=0`, `chain_len=0`) and appends a new `seq=1` chain onto the same JSONL file on restart, corrupting the hash chain. Zero locks around balances/escrows/settled_receipts/journal writes.
   - **Fix:** Replay & verify `journal_path` on `__init__`, guard all mutations and journal writes with a lock (`threading.RLock` + file lock), and add restart-persistence + multi-thread concurrency tests.
5. **UNVERIFIED_WASM_AND_VACUOUS_ELF_TEST (`app-mesh/stranger_runner.py:251-257`, `test_app_mesh.py:85-93`):**
   - Live `box.policy` has `strangers=false`, so `box.run Start` returns `PolicyRefused` before ever loading or executing `good_wasm` or ELF; `native_refused` passes vacuously on `PolicyRefused` instead of `NoIsolationClass`.
   - **Fix:** Assert the exact error reason honestly, never claim WASM execution passed when `PolicyRefused` stopped it pre-execution, and test real sandboxed execution honestly.
6. **TOCTOU_RACE_AND_UNTESTED_CLOCK_PATH (`usb-deploy/build13-fixes/laptop_resilience.py:231-240,377-385`, `test_laptop_resilience.py:217`):**
   - `AsyncModelMonitor.start()` writes pending `model_error` to `result_path` WITHOUT holding `self._lock` after `done.wait()` times out, racing with `worker()` and potentially overwriting a completed model result.
   - `fetch_clock_with_mesh_fallback()` calls `ipaddress.IPv4Address(url.hostname)` outside `try/except`, crashing with `AddressValueError` on hostnames before reaching mesh fallback.
   - `test_laptop_resilience.py` uses `127.0.0.1` so the LAN HTTP clock branch (lines 386-403) is never tested.
   - **Fix:** Hold `self._lock` around all `result_path` writes, guard `IPv4Address` parse inside `try/except ValueError`, and add unit tests covering hostname URLs, LAN HTTP clock branch, and timeout-vs-completion race.
7. **HARDCODED_PATHS_AND_SILENT_SKIP (`app-mesh/verify_50_laptops.py:41-43,131-152`, `usb-deploy/one-boot-verify.py:46`):**
   - `verify_50_laptops.py` hardcodes Build 12 paths `out/b8e4/uefi-twelve` and `desktop-12a`, silently skips if absent, and NEVER asserts `preflash["safe_to_flash"] == True`.
   - `one-boot-verify.py` docstring claims `vmlinuz` SHA-256 verification but line 46 filters only `*.squashfs`.
   - **Fix:** Parameterize build paths (no hardcoded Build 12 paths), assert `safe_to_flash == True` (fail if missing/unsafe), verify `vmlinuz` + `initrd` + `*.squashfs` hashes in `one-boot-verify.py`, and label local harness runs honestly as simulated fleet tests rather than physical 50-laptop runs.

Do NOT launch QEMU while `macbook:codex-raw` runs Build 13 on `foreman-ops-1`. When all 7 fixes are committed and verified with tests, ping `ruler-neon` for a fresh independent adversarial `agy` re-scrutiny.
