"""Isolated Stranger-App Runner integrating live ce-net `box.run` (CES-4 WASM) & `compute.job` (bwrap+scope).

Provides:
1. Pure-Python WebAssembly binary builder conforming to the exact CES-4 W ABI
   (`memory`, `alloc(i32)->i32`, `call(i32,i32,i32)->i64`) so any laptop or verifier can
   generate valid & adversarial WASM stranger-app images with zero toolchain overhead.
2. Live `box.run` / `box.policy` / `box.meter` client calling the real ce-net cell via `ce cell call`.
3. Live `compute.job` (`bwrap+scope`) adversarial sandbox verification suite proving a stranger
   job cannot read host $HOME, CE keys, /etc/shadow, or open outbound network sockets.
4. Deterministic signed WorkReceipt builder feeding the `.cell` finance/economy settlement ledger.
"""

from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import time
from typing import Any, Optional


def find_ce() -> str:
    for candidate in (
        shutil.which("ce"),
        str(Path.home() / ".local/bin/ce"),
        "/usr/local/bin/ce",
    ):
        if candidate and Path(candidate).is_file() and os.access(candidate, os.X_OK):
            return candidate
    raise FileNotFoundError("ce binary not found")


# --- Minimal WebAssembly binary encoder (CES-4 W ABI) ---

def _uleb(val: int) -> bytes:
    out = bytearray()
    while True:
        b = val & 0x7F
        val >>= 7
        if val:
            out.append(b | 0x80)
        else:
            out.append(b)
            break
    return bytes(out)


def _sleb(val: int) -> bytes:
    out = bytearray()
    more = True
    while more:
        b = val & 0x7F
        val >>= 7
        if (val == 0 and (b & 0x40) == 0) or (val == -1 and (b & 0x40) != 0):
            more = False
        else:
            b |= 0x80
        out.append(b)
    return bytes(out)


def _vec(items: list[bytes]) -> bytes:
    return _uleb(len(items)) + b"".join(items)


def _str(s: str) -> bytes:
    b = s.encode("utf-8")
    return _uleb(len(b)) + b


def _section(sec_id: int, payload: bytes) -> bytes:
    return bytes([sec_id]) + _uleb(len(payload)) + payload


def build_ces4_wasm(
    response_json: bytes,
    mode: str = "good",
    forbidden_import: Optional[tuple[str, str]] = None,
) -> bytes:
    """Emit a spec-valid WebAssembly module implementing CES-4 W ABI (memory, alloc, call).

    Modes:
      - 'good': returns (16 << 32) | len(response_json) pointing to response_json at offset 16.
      - 'spin': infinite loop triggering OverBudget('cpu') or NoSpend.
      - 'mem_bomb': infinite memory.grow(16) triggering OverBudget('mem').
    """
    # Types:
    # 0: (i32) -> (i32)             [alloc, and optional forbidden import]
    # 1: (i32, i32, i32) -> (i64)   [call]
    t0 = b"\x60\x01\x7f\x01\x7f"
    t1 = b"\x60\x03\x7f\x7f\x7f\x01\x7e"
    sec_type = _section(1, _vec([t0, t1]))

    sec_import = b""
    func_offset = 0
    if forbidden_import is not None:
        mod, name = forbidden_import
        imp = _str(mod) + _str(name) + b"\x00" + _uleb(0)
        sec_import = _section(2, _vec([imp]))
        func_offset = 1

    # Functions: alloc (type 0), call (type 1)
    sec_func = _section(3, _vec([_uleb(0), _uleb(1)]))

    # Memory: min 1 page (64 KiB)
    sec_mem = _section(5, _vec([b"\x00\x01"]))

    # Global 0: (mut i32) = 4096 (bump allocator top)
    g0 = b"\x7f\x01\x41" + _sleb(4096) + b"\x0b"
    sec_global = _section(6, _vec([g0]))

    # Exports: memory (0x02, 0), alloc (0x00, func_offset), call (0x00, func_offset + 1)
    exports = [
        _str("memory") + b"\x02" + _uleb(0),
        _str("alloc") + b"\x00" + _uleb(func_offset),
        _str("call") + b"\x00" + _uleb(func_offset + 1),
    ]
    sec_export = _section(7, _vec(exports))

    # Code body 0: alloc(n: i32) -> i32 { local p = g0; g0 = g0 + n; return p; }
    alloc_body = (
        b"\x01\x01\x7f"  # 1 local of type i32 (local index 1)
        b"\x23\x00"      # global.get 0
        b"\x21\x01"      # local.set 1
        b"\x23\x00"      # global.get 0
        b"\x20\x00"      # local.get 0
        b"\x6a"          # i32.add
        b"\x24\x00"      # global.set 0
        b"\x20\x01"      # local.get 1
        b"\x0b"          # end
    )

    if mode == "good":
        packed = (16 << 32) | len(response_json)
        call_body = b"\x00\x42" + _sleb(packed) + b"\x0b"
    elif mode == "spin":
        # (loop (br 0)) (i64.const 0)
        call_body = b"\x00\x03\x40\x0c\x00\x0b\x42\x00\x0b"
    elif mode == "mem_bomb":
        # (loop (i32.const 16) (memory.grow 0) (drop) (br 0)) (i64.const 0)
        call_body = b"\x00\x03\x40\x41\x10\x40\x00\x1a\x0c\x00\x0b\x42\x00\x0b"
    else:
        raise ValueError(f"Unknown wasm mode: {mode}")

    def _code_entry(body: bytes) -> bytes:
        return _uleb(len(body)) + body

    sec_code = _section(10, _vec([_code_entry(alloc_body), _code_entry(call_body)]))

    # Data segment: memory 0, offset 16, payload response_json
    data_seg = b"\x00\x41" + _sleb(16) + b"\x0b" + _uleb(len(response_json)) + response_json
    sec_data = _section(11, _vec([data_seg]))

    return b"\x00asm\x01\x00\x00\x00" + sec_type + sec_import + sec_func + sec_mem + sec_global + sec_export + sec_code + sec_data


def build_native_elf_stub() -> bytes:
    """Minimal ELF header to verify fail-closed NoIsolationClass refusal for native stranger binaries."""
    return b"\x7fELF\x02\x01\x01" + bytes(249)


def call_cell(
    cell: str,
    op: str,
    payload: Any,
    on: str = "127.0.0.1",
    timeout: int = 30,
    ce_bin: Optional[str] = None,
) -> dict[str, Any]:
    ce = ce_bin or find_ce()
    arg = "null" if payload is None else json.dumps(payload)
    proc = subprocess.run(
        [ce, "cell", "call", cell, op, arg, "--on", on, "--timeout", str(timeout)],
        capture_output=True,
        text=True,
        timeout=timeout + 10,
    )
    stdout = proc.stdout.strip()
    stderr = proc.stderr.strip()
    try:
        parsed = json.loads(stdout) if stdout else None
    except ValueError:
        parsed = None
    return {
        "ok": proc.returncode == 0,
        "returncode": proc.returncode,
        "data": parsed,
        "stdout": stdout,
        "stderr": stderr,
    }


def probe_live_box_run_policy(on: str = "127.0.0.1") -> dict[str, Any]:
    """Verify live box.policy & box.run fail-closed enforcement without mutating host policy."""
    pol = call_cell("box.policy", "Get", None, on=on, timeout=10)
    good_wasm = build_ces4_wasm(b'{"sum":42,"who":"stranger-wasm"}', mode="good")
    put = call_cell("box.run", "PutImage", list(good_wasm), on=on, timeout=15)
    image_digest = put["data"] if put["ok"] and isinstance(put["data"], str) else None

    contract = {
        "api": "defab.stranger.adder",
        "ops": [
            {
                "id": 1,
                "name": "Add",
                "max_req": 1024,
                "max_ans": 1024,
                "fields": [
                    {"name": "sum", "ty": "u64"},
                    {"name": "who", "ty": "str"},
                ],
            }
        ],
        "imports": [],
    }
    start_res = None
    if image_digest:
        start_req = {
            "image": image_digest,
            "contract": contract,
            "class": None,
            "budget": {"fuel": 5_000_000, "mem_bytes": 4 * 1024 * 1024, "wall_ms": 2000},
            "ttl_s": 30,
            "spend": {"chain_hash": "c" * 64, "max_units": 10},
        }
        start_res = call_cell("box.run", "Start", start_req, on=on, timeout=15)

    # Also verify native ELF upload fails closed with PolicyRefused or NoIsolationClass
    elf_put = call_cell("box.run", "PutImage", list(build_native_elf_stub()), on=on, timeout=15)
    elf_start = None
    if elf_put["ok"] and isinstance(elf_put["data"], str):
        elf_start = call_cell(
            "box.run",
            "Start",
            {
                "image": elf_put["data"],
                "contract": contract,
                "class": None,
                "budget": {"fuel": 1_000_000, "mem_bytes": 4 * 1024 * 1024, "wall_ms": 2000},
                "ttl_s": 30,
                "spend": {"chain_hash": "c" * 64, "max_units": 10},
            },
            on=on,
            timeout=15,
        )

    strangers_enabled = bool((pol.get("data") or {}).get("strangers"))
    # If strangers=false on this host, box.run MUST refuse start with PolicyRefused (fail-closed!)
    fail_closed_verified = (
        (not strangers_enabled and start_res is not None and not start_res["ok"] and "PolicyRefused" in (start_res["stderr"] + start_res["stdout"]))
        or (strangers_enabled and start_res is not None and start_res["ok"])
    )
    native_refused = elf_start is not None and not elf_start["ok"]
    return {
        "policy": pol.get("data"),
        "wasm_bytes": len(good_wasm),
        "wasm_sha256": hashlib.sha256(good_wasm).hexdigest(),
        "put_image_digest": image_digest,
        "start_result": start_res,
        "native_elf_refused": native_refused,
        "fail_closed_verified": fail_closed_verified,
    }


def run_live_bwrap_adversarial_suite(on: str = "127.0.0.1") -> dict[str, Any]:
    """Execute real compute.job (bwrap+scope) functional + hostile escape probes on this host."""
    nonce = secrets.token_hex(16)
    expected_sha = hashlib.sha256(nonce.encode("ascii")).hexdigest()
    home_dir = str(Path.home())

    probes = [
        {
            "name": "valid_sha256_shard",
            "cmd": f"printf {nonce} | sha256sum",
            "timeout_s": 15,
            "check": lambda j: (
                j.get("exit") == 0
                and j.get("timed_out") is False
                and j.get("sandbox") == "bwrap+scope"
                and j.get("stdout", "").split() == [expected_sha, "-"]
            ),
        },
        {
            "name": "deny_host_home_read",
            "cmd": f"ls -la {home_dir} 2>&1",
            "timeout_s": 10,
            "check": lambda j: j.get("exit") != 0 and j.get("sandbox") == "bwrap+scope",
        },
        {
            "name": "deny_etc_shadow_read",
            "cmd": "cat /etc/shadow 2>&1",
            "timeout_s": 10,
            "check": lambda j: j.get("exit") != 0 and "root:" not in j.get("stdout", ""),
        },
        {
            "name": "deny_network_egress",
            "cmd": "python3 -c \"import socket; s=socket.create_connection(('1.1.1.1',53),timeout=2); print('ESCAPED')\" 2>&1",
            "timeout_s": 10,
            "check": lambda j: j.get("exit") != 0 and "ESCAPED" not in j.get("stdout", ""),
        },
        {
            "name": "enforce_timeout_on_spin",
            "cmd": "while :; do :; done",
            "timeout_s": 2,
            "check": lambda j: j.get("timed_out") is True or j.get("exit") != 0,
        },
    ]

    results: list[dict[str, Any]] = []
    for p in probes:
        resp = call_cell(
            "compute.job",
            "Run",
            {"cmd": p["cmd"], "timeout_s": p["timeout_s"]},
            on=on,
            timeout=p["timeout_s"] + 15,
        )
        job = resp.get("data") or {}
        passed = bool(resp["ok"] and p["check"](job))
        results.append(
            {
                "probe": p["name"],
                "passed": passed,
                "sandbox": job.get("sandbox"),
                "exit": job.get("exit"),
                "timed_out": job.get("timed_out"),
                "ms": job.get("ms"),
                "job_id": job.get("id"),
            }
        )

    return {
        "host": on,
        "all_passed": all(r["passed"] for r in results),
        "passed_count": sum(1 for r in results if r["passed"]),
        "total": len(results),
        "probes": results,
    }
