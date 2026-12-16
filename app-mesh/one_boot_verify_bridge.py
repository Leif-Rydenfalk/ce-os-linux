"""Thin import bridge for usb-deploy/one-boot-verify.py (hyphenated CLI script)."""

from __future__ import annotations

import importlib.util
from pathlib import Path
from typing import Any


def run_preflash_if_present(release_dir: Path, manifest_path: Path) -> dict[str, Any]:
    if not release_dir.is_dir() or not manifest_path.is_file():
        return {"skipped": True, "reason": "release_dir or manifest not present locally"}
    script = Path(__file__).resolve().parent.parent / "usb-deploy/one-boot-verify.py"
    spec = importlib.util.spec_from_file_location("one_boot_verify", script)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    res = mod.verify_preflash(release_dir, manifest_path)
    return {
        "safe_to_flash": res["safe_to_flash"],
        "layers_checked": res["layers_checked"],
        "failures": res["failures"],
    }
