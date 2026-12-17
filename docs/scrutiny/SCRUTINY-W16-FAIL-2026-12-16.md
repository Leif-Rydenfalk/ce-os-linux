# Independent Adversarial Re-Scrutiny Report — `w16` (commit `7263915`)

- **Scrutinizer:** `scrutinizer-ce-os-w16-neon` (Gemini 4 Neon High, 2026-12-16 04:27 UTC)
- **Verdict:** **FAIL**
- **Score:** **72 / 100** (up from 32 -> 48 -> 72; only 5 surgical fixes left to cross >=90 PASS!)
- **would_client_cancel:** **true** (due to critical hex-case PoP replay)

## 5 Surgical Fixes Required for PASS >= 90

1. **D3-POP-HEX-CASE-REPLAY (CRITICAL — `economy-cell/ledger.py:206-229,246-273`; `economy-cell/server.py:50-65`):**
   - `PopReplayCache.check_and_consume()` hashes raw unnormalized strings `f'{requester}|{pop_msg}|{pop_sig}'`, while `ce-iam` parses hex case-insensitively -> flipping case of 1 hex char in `X-CE-Pop-Sig`/`X-CE-Pop-Msg`/`X-CE-Requester` allowed 5x mint replay and 3x payout drain.
   - **Fix:** Normalize `.strip().lower()` (and validate canonical hex via `bytes.fromhex`) BEFORE hashing in `PopReplayCache.check_and_consume()` and `CeIamAuthorizer`/`server.py`; fail closed if `pop-replay.json` is corrupted instead of silently passing. Add regression test proving uppercase/mixed-case hex replay returns `409`.
2. **D7-INITRD-VERIFIED-SKIP (HIGH — `usb-deploy/one-boot-verify.py:120-126`):**
   - Line 122 skips `initrd.img` check when declared in `manifest['verified']` (`checked initrd.img <bytes> <sha256>`) or `""` in `manifest['inputs']` and missing from `release_dir`.
   - **Fix:** Gate on `if expected_initrd or 'initrd.img' in inputs or initrd_path is not None or (release_dir / 'initrd.img').is_file():` and add regression test.
3. **D4-RUNNING-VERIFY-INPLACE-TAMPER (MEDIUM — `economy-cell/ledger.py:488-502,736-749`):**
   - `verify_integrity()` on a running ledger only checks in-memory `self.chain`, missing in-place disk tamper of earlier rows; `_sync_from_journal_locked()` mutates `self.balances`/`self.chain` incrementally before updating `_head_hash`.
   - **Fix:** Re-verify the full disk journal on `verify_integrity()` and stage synced rows/state atomically before committing to `self.balances`/`self.chain`. Add live in-place disk tamper regression test.
4. **D1-ALPINE-RUNTIME-CRYPTOGRAPHY (LOW — `iso/build-ce-os-iso.sh:24`):**
   - Add `py3-cryptography` to `apk add` in `iso/build-ce-os-iso.sh:24`.
5. **D6-NONSTRING-RECEIVER (LOW — `usb-deploy/build13-fixes/laptop_resilience.py:379-385`):**
   - Guard `isinstance(receiver, str)` (and catch `AttributeError`) so non-string JSON receiver values fall back cleanly to mesh clock.

Do NOT launch QEMU while `codex-raw` runs Build 13. Commit cleanly and ping `ruler-neon` for final >=90 PASS sign-off!
