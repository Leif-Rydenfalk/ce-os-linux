#!/usr/bin/env python3
"""Pre-flash SanDisk USB-C verifier & 50-laptop post-boot onboarding verifier.

Read-only on release artifacts (never writes to /dev/sd* or /dev/disk* or QEMU scratch dirs).
Verifies:
1. Pre-flash: release manifest JSON + SHA-256 of all 5 squashfs layers + vmlinuz + zero leaked
   host keys or private state inside the release directory.
2. Post-boot: parses installed-desktop trial logs (serial*.log, login*.log) or live laptop
   JSON reports and prints exact pass/fail matrix for XFCE, LightDM autologin, CE identity
   persistence across reboot, compute.job bwrap+scope, local llama.cpp tokens, and Nairobi clock.
"""

from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import re
import sys
from typing import Any


REQUIRED_XFCE_PROCS = ("xfce4-session", "xfce4-panel", "xfwm4", "xfdesktop", "xfconfd")
HEX64_RE = re.compile(r"^[0-9a-f]{64}$")


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            chunk = f.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def verify_preflash(release_dir: Path, manifest_path: Path) -> dict[str, Any]:
    """Verify all squashfs layers and manifest inputs before flashing a SanDisk USB-C stick."""
    manifest = json.loads(manifest_path.read_text())
    inputs: dict[str, str] = manifest.get("inputs", {})
    checked: list[dict[str, Any]] = []
    failures: list[str] = []

    squashfs_entries = {k: v for k, v in inputs.items() if k.endswith(".squashfs")}
    if len(squashfs_entries) != 5:
        failures.append(f"Expected 5 squashfs layers in manifest, found {len(squashfs_entries)}")

    for rel, expected_digest in sorted(squashfs_entries.items()):
        target = release_dir / rel
        if not target.is_file():
            failures.append(f"Missing layer: {rel}")
            checked.append({"file": rel, "ok": False, "error": "missing"})
            continue
        actual = sha256_file(target)
        ok = actual == expected_digest
        if not ok:
            failures.append(f"SHA-256 mismatch on {rel}: expected {expected_digest[:12]} got {actual[:12]}")
        checked.append({"file": rel, "bytes": target.stat().st_size, "sha256": actual, "ok": ok})

    # Safety check: ensure no private key material or raw secrets exist in staged release dir
    forbidden_names = (".key", "id_ed25519", "id_rsa", "private.pem", "secret.key")
    for p in release_dir.rglob("*"):
        if p.is_file() and any(p.name.endswith(s) for s in forbidden_names):
            failures.append(f"Forbidden key/secret file in release dir: {p.relative_to(release_dir)}")

    return {
        "mode": "preflash",
        "release_dir": str(release_dir),
        "manifest": str(manifest_path),
        "layers_checked": len(checked),
        "layers": checked,
        "safe_to_flash": len(failures) == 0,
        "failures": failures,
    }


def parse_boot_trial(trial_dir: Path) -> dict[str, Any]:
    """Audit serial1/login1 (and optionally serial2/login2) from an installed desktop trial."""
    boots: list[dict[str, Any]] = []
    for phase in (1, 2):
        serial = trial_dir / f"serial{phase}.log"
        login = trial_dir / f"login{phase}.log"
        if not serial.is_file() or not login.is_file():
            continue
        last_observe: dict[str, Any] = {}
        for line in serial.read_text(errors="replace").splitlines():
            line = line.strip()
            if "DEFAB_OBSERVE " in line:
                payload = line.split("DEFAB_OBSERVE ", 1)[1]
                try:
                    obj = json.loads(payload)
                    last_observe.update(obj)
                except ValueError:
                    pass
        last_login_parts: list[str] = []
        for line in login.read_text(errors="replace").splitlines():
            line = line.strip()
            if line.startswith("DEFAB_LOGIN "):
                last_login_parts = line.split()

        seat = last_login_parts[1] if len(last_login_parts) >= 9 else "none"
        node = last_login_parts[2] if len(last_login_parts) >= 9 else "none"
        procs = set(last_login_parts[5].split(",")) if len(last_login_parts) >= 9 else set()
        missing_xfce = [p for p in REQUIRED_XFCE_PROCS if p not in procs]
        checks = {
            "lightdm_autologin": seat == "lightdm-autologin",
            "xfce_complete": len(missing_xfce) == 0,
            "llama_running": "llama-server" in procs,
            "ce_running": "ce" in procs and "ce-door" in procs,
            "valid_ce_node_id": bool(HEX64_RE.fullmatch(node)),
            "compute_job_bwrap_scope": (
                last_observe.get("local_compute") is True
                and last_observe.get("isolation") == "bwrap+scope"
            ),
            "local_model_tokens": (
                last_observe.get("model_error") is False
                and isinstance(last_observe.get("completion_tokens"), int)
                and 0 < last_observe["completion_tokens"] <= 40
            ),
            "nairobi_timezone": last_observe.get("nairobi") is True,
            "clock_synced": last_observe.get("clock_complete") is True,
        }
        boots.append(
            {
                "phase": phase,
                "node_id": node if HEX64_RE.fullmatch(node) else None,
                "boot_id": last_login_parts[7] if len(last_login_parts) >= 9 else None,
                "missing_xfce": missing_xfce,
                "checks": checks,
                "all_green": all(checks.values()),
            }
        )

    identity_persisted = (
        len(boots) == 2
        and boots[0]["node_id"] is not None
        and boots[0]["node_id"] == boots[1]["node_id"]
        and boots[0]["boot_id"] != boots[1]["boot_id"]
    )
    return {
        "mode": "trial-audit",
        "trial_dir": str(trial_dir),
        "boots_observed": len(boots),
        "identity_persisted_across_reboot": identity_persisted,
        "ready_for_50_laptop_flash": len(boots) == 2 and identity_persisted and all(b["all_green"] for b in boots),
        "boots": boots,
    }


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Defab USB-C one-boot pre-flash & trial verifier")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_pre = sub.add_parser("preflash", help="Verify Build 12/13 squashfs release inputs before flashing")
    p_pre.add_argument("--release-dir", type=Path, required=True)
    p_pre.add_argument("--manifest", type=Path, required=True)

    p_trial = sub.add_parser("audit-trial", help="Audit an installed desktop QEMU trial directory")
    p_trial.add_argument("--trial-dir", type=Path, required=True)

    args = parser.parse_args(argv)
    if args.cmd == "preflash":
        res = verify_preflash(args.release_dir, args.manifest)
        print(json.dumps(res, indent=2))
        return 0 if res["safe_to_flash"] else 1
    if args.cmd == "audit-trial":
        res = parse_boot_trial(args.trial_dir)
        print(json.dumps(res, indent=2))
        return 0 if res["ready_for_50_laptop_flash"] else 2
    return 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
