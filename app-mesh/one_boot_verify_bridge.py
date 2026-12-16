"""Strict bridge for usb-deploy/one-boot-verify.py — NEVER silently skips missing artifacts."""

from __future__ import annotations

import importlib.util
from pathlib import Path
from typing import Any, Optional


def run_preflash_strict(
    release_dir: Path,
    manifest_path: Path,
    vmlinuz_path: Optional[Path] = None,
    initrd_path: Optional[Path] = None,
    require_production_ready: bool = False,
) -> dict[str, Any]:
    if not release_dir.is_dir():
        raise FileNotFoundError(f"Release dir not found: {release_dir}")
    if not manifest_path.is_file():
        raise FileNotFoundError(f"Release manifest not found: {manifest_path}")
    script = Path(__file__).resolve().parent.parent / "usb-deploy/one-boot-verify.py"
    spec = importlib.util.spec_from_file_location("one_boot_verify", script)
    if spec is None or spec.loader is None:
        raise ImportError(f"Unable to load one-boot-verify module from {script}")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod.verify_preflash(
        release_dir,
        manifest_path,
        vmlinuz_path=vmlinuz_path,
        initrd_path=initrd_path,
        require_production_ready=require_production_ready,
    )
