#!/usr/bin/env python3
"""Pre-flash SanDisk USB-C verifier & installed-desktop trial verifier (w8 hardened).

Read-only on release artifacts (never writes to /dev/sd* or /dev/disk* or QEMU scratch dirs).
Verifies:
1. Pre-flash:
   - All 5 `*.squashfs` layers in `manifest["inputs"]`
   - `layers/grub.cfg` (when present in `manifest["inputs"]`)
   - `vmlinuz` SHA-256 against `manifest["verified"]` (or `--vmlinuz-sha256`), REQUIRED whenever
     the manifest lists a `vmlinuz` digest (fail-closed if missing or mismatched!)
   - `initrd` SHA-256 when `--initrd` is supplied or `initrd.img` exists in `release_dir`
   - Zero leaked private key files in `release_dir`
   - Honestly surfaces `manifest_desktop_boot_verified` and `manifest_production_ready` (and
     enforces them when `--require-production-ready` is passed).
2. Post-boot trial audit:
   - Parses `serial*.log` and `login*.log` for XFCE, LightDM autologin, CE identity persistence,
     `compute.job` `bwrap+scope`, local model tokens, Nairobi timezone, and clock sync.
"""

from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import re
import sys
from typing import Any, Optional

REQUIRED_XFCE_PROCS = ("xfce4-session", "xfce4-panel", "xfwm4", "xfdesktop", "xfconfd")
HEX64_RE = re.compile(r"^[0-9a-f]{64}$")
VERIFIED_LINE_RE = re.compile(r"^checked\s+(\S+)\s+(\d+)\s+([0-9a-f]{64})$")


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            chunk = f.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def inspect_verified_lines(manifest: dict[str, Any]) -> tuple[dict[str, dict[str, Any]], list[str]]:
    """Parse `manifest["verified"]` lines and report malformed/uppercase `checked ...` lines."""
    out: dict[str, dict[str, Any]] = {}
    errors: list[str] = []
    verified = manifest.get("verified", [])
    if not isinstance(verified, list):
        return out, ["manifest['verified'] must be a list"]
    for idx, line in enumerate(verified):
        if not isinstance(line, str):
            errors.append(f"manifest['verified'][{idx}] is not a string")
            continue
        stripped = line.strip()
        m = VERIFIED_LINE_RE.match(stripped)
        if m:
            out[m.group(1)] = {"bytes": int(m.group(2)), "sha256": m.group(3)}
        elif stripped.lower().startswith("checked ") or "initrd" in stripped.lower() or "vmlinuz" in stripped.lower():
            errors.append(f"Malformed/non-canonical verified digest line in manifest: {stripped!r}")
    return out, errors


def parse_verified_digests(manifest: dict[str, Any]) -> dict[str, dict[str, Any]]:
    digests, _ = inspect_verified_lines(manifest)
    return digests


def verify_preflash(
    release_dir: Path,
    manifest_path: Path,
    vmlinuz_path: Optional[Path] = None,
    initrd_path: Optional[Path] = None,
    require_production_ready: bool = False,
) -> dict[str, Any]:
    """Verify squashfs layers, vmlinuz, grub.cfg, optional initrd & secret hygiene."""
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    inputs: dict[str, str] = manifest.get("inputs", {})
    verified_digests, verified_errors = inspect_verified_lines(manifest)
    checked: list[dict[str, Any]] = []
    failures: list[str] = list(verified_errors)

    # 1. Verify all 5 squashfs layers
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

    # 2. Verify grub.cfg if declared in manifest
    if "layers/grub.cfg" in inputs:
        grub_candidates = [release_dir / "layers/grub.cfg", release_dir / "desktop/office.cfg"]
        grub_file = next((p for p in grub_candidates if p.is_file()), None)
        if grub_file is None:
            failures.append("Missing grub.cfg declared in manifest")
            checked.append({"file": "grub.cfg", "ok": False, "error": "missing"})
        else:
            actual = sha256_file(grub_file)
            ok = actual == inputs["layers/grub.cfg"]
            if not ok:
                failures.append("SHA-256 mismatch on grub.cfg")
            checked.append({"file": str(grub_file.relative_to(release_dir)), "bytes": grub_file.stat().st_size, "sha256": actual, "ok": ok})

    # 3. Verify vmlinuz SHA-256 (ALWAYS REQUIRED — refuse manifests omitting kernel digest!)
    expected_vmlinuz = verified_digests.get("vmlinuz", {}).get("sha256") or inputs.get("vmlinuz")
    if not expected_vmlinuz:
        failures.append("Manifest missing required vmlinuz SHA-256 digest")
        checked.append({"file": "vmlinuz", "ok": False, "error": "digest_missing_in_manifest"})
    else:
        kern = vmlinuz_path if vmlinuz_path is not None else (release_dir / "vmlinuz")
        if not kern.is_file():
            failures.append(f"Missing vmlinuz (expected at {kern}; pass --vmlinuz <path>)")
            checked.append({"file": "vmlinuz", "ok": False, "error": "missing"})
        else:
            actual = sha256_file(kern)
            ok = actual == expected_vmlinuz
            if not ok:
                failures.append(f"SHA-256 mismatch on vmlinuz: expected {expected_vmlinuz[:12]} got {actual[:12]}")
            checked.append({"file": "vmlinuz", "path": str(kern), "bytes": kern.stat().st_size, "sha256": actual, "ok": ok})

    # 4. Verify initrd: MANDATORY whenever declared in manifest (inputs OR verified) or present/supplied
    initrd_in_inputs = inputs.get("initrd.img")
    if initrd_in_inputs is not None and (not isinstance(initrd_in_inputs, str) or not HEX64_RE.fullmatch(initrd_in_inputs)):
        failures.append(f"Malformed/non-canonical initrd.img SHA-256 in manifest inputs: {initrd_in_inputs!r}")
        expected_initrd = None
    else:
        expected_initrd = initrd_in_inputs or verified_digests.get("initrd.img", {}).get("sha256")
    if expected_initrd or "initrd.img" in inputs or initrd_path is not None or (release_dir / "initrd.img").is_file():
        init_f = initrd_path if initrd_path is not None else (release_dir / "initrd.img")
        if not expected_initrd:
            failures.append("initrd.img declared/present without a valid expected SHA-256 digest in manifest")
            checked.append({"file": "initrd.img", "ok": False, "error": "digest_missing_in_manifest"})
        elif not init_f.is_file():
            failures.append(f"Missing initrd.img declared in manifest (expected at {init_f}; pass --initrd <path>)")
            checked.append({"file": "initrd.img", "ok": False, "error": "missing"})
        else:
            actual = sha256_file(init_f)
            ok = actual == expected_initrd
            if not ok:
                failures.append(f"SHA-256 mismatch on initrd.img: expected {expected_initrd[:12]} got {actual[:12]}")
            checked.append({"file": "initrd.img", "path": str(init_f), "bytes": init_f.stat().st_size, "sha256": actual, "ok": ok})

    # 5. Secret hygiene check: refuse if private keys exist inside release dir
    forbidden_names = (".key", "id_ed25519", "id_rsa", "private.pem", "secret.key")
    for p in release_dir.rglob("*"):
        if p.is_file() and any(p.name.endswith(s) for s in forbidden_names):
            failures.append(f"Forbidden key/secret file in release dir: {p.relative_to(release_dir)}")

    # 6. Respect manifest desktop_boot_verified / production_ready flags honestly
    desktop_verified = manifest.get("desktop_boot_verified")
    prod_ready = manifest.get("production_ready")
    if require_production_ready:
        if desktop_verified is not True:
            failures.append("Manifest reports desktop_boot_verified != true")
        if prod_ready is not True:
            failures.append("Manifest reports production_ready != true")

    return {
        "mode": "preflash",
        "build": manifest.get("build"),
        "release_dir": str(release_dir),
        "manifest": str(manifest_path),
        "manifest_desktop_boot_verified": desktop_verified,
        "manifest_production_ready": prod_ready,
        "files_checked": len(checked),
        "checked": checked,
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

    p_pre = sub.add_parser("preflash", help="Verify squashfs layers, vmlinuz, grub.cfg & secret hygiene")
    p_pre.add_argument("--release-dir", type=Path, required=True)
    p_pre.add_argument("--manifest", type=Path, required=True)
    p_pre.add_argument("--vmlinuz", type=Path, default=None)
    p_pre.add_argument("--initrd", type=Path, default=None)
    p_pre.add_argument("--require-production-ready", action="store_true")

    p_trial = sub.add_parser("audit-trial", help="Audit an installed desktop QEMU trial directory")
    p_trial.add_argument("--trial-dir", type=Path, required=True)

    args = parser.parse_args(argv)
    if args.cmd == "preflash":
        res = verify_preflash(
            args.release_dir,
            args.manifest,
            vmlinuz_path=args.vmlinuz,
            initrd_path=args.initrd,
            require_production_ready=args.require_production_ready,
        )
        print(json.dumps(res, indent=2))
        return 0 if res["safe_to_flash"] else 1
    if args.cmd == "audit-trial":
        res = parse_boot_trial(args.trial_dir)
        print(json.dumps(res, indent=2))
        return 0 if res["ready_for_50_laptop_flash"] else 2
    return 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
