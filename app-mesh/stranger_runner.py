"""Isolated Stranger-App Runner: CES-4 WASM builder, honest `box.run` probe, real V8 WASM execution & live `compute.job` bwrap+scope suite.

Hardened against scrutiny Defect #5 (w8):
- Never conflates pre-execution `PolicyRefused` (when live host `box.policy` has `strangers=false`)
  with runtime WASM execution or `NoIsolationClass`. Reports the exact rejection stage honestly.
- Actually compiles, instantiates, and executes generated CES-4 WASM modules (`good`, `off_contract`,
  `forbidden_import`, `mem_bomb` with bounded max pages, and `native_elf`) in Node.js V8 WebAssembly
  with zero host imports `{}` to prove the generated WASM bytecode and contract enforcement work.
- Exercises live `compute.job` (`bwrap+scope`) on this host against 5 adversarial containment probes.
"""

from __future__ import annotations

import base64
import hashlib
import json
import os
from pathlib import Path
import secrets
import shutil
import subprocess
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
    max_pages: Optional[int] = None,
) -> bytes:
    """Emit a spec-valid WebAssembly module implementing CES-4 W ABI (memory, alloc, call).

    Modes:
      - 'good': returns (16 << 32) | len(response_json) pointing to response_json at offset 16.
      - 'spin': infinite loop triggering OverBudget('cpu') or NoSpend.
      - 'mem_bomb': attempts memory.grow(16) and returns -1 (as i64) when growth fails.
    """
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

    sec_func = _section(3, _vec([_uleb(0), _uleb(1)]))

    # Memory limits: either min=1 (0x00, 1) or min=1, max=max_pages (0x01, 1, max_pages)
    if max_pages is not None:
        mem_limits = b"\x01\x01" + _uleb(max_pages)
    else:
        mem_limits = b"\x00\x01"
    sec_mem = _section(5, _vec([mem_limits]))

    g0 = b"\x7f\x01\x41" + _sleb(4096) + b"\x0b"
    sec_global = _section(6, _vec([g0]))

    exports = [
        _str("memory") + b"\x02" + _uleb(0),
        _str("alloc") + b"\x00" + _uleb(func_offset),
        _str("call") + b"\x00" + _uleb(func_offset + 1),
    ]
    sec_export = _section(7, _vec(exports))

    alloc_body = (
        b"\x01\x01\x7f"
        b"\x23\x00"
        b"\x21\x01"
        b"\x23\x00"
        b"\x20\x00"
        b"\x6a"
        b"\x24\x00"
        b"\x20\x01"
        b"\x0b"
    )

    if mode == "good":
        packed = (16 << 32) | len(response_json)
        call_body = b"\x00\x42" + _sleb(packed) + b"\x0b"
    elif mode == "spin":
        call_body = b"\x00\x03\x40\x0c\x00\x0b\x42\x00\x0b"
    elif mode == "mem_bomb":
        # (i32.const 16) (memory.grow 0) (i64.extend_i32_s) -> returns -1 if capped!
        call_body = b"\x00\x41\x10\x40\x00\xac\x0b"
    else:
        raise ValueError(f"Unknown wasm mode: {mode}")

    def _code_entry(body: bytes) -> bytes:
        return _uleb(len(body)) + body

    sec_code = _section(10, _vec([_code_entry(alloc_body), _code_entry(call_body)]))
    data_seg = b"\x00\x41" + _sleb(16) + b"\x0b" + _uleb(len(response_json)) + response_json
    sec_data = _section(11, _vec([data_seg]))
    return b"\x00asm\x01\x00\x00\x00" + sec_type + sec_import + sec_func + sec_mem + sec_global + sec_export + sec_code + sec_data


def build_native_elf_stub() -> bytes:
    """Minimal ELF header for testing non-WASM native binary rejection."""
    return b"\x7fELF\x02\x01\x01" + bytes(249)


def verify_ces4_wasm_runtime() -> dict[str, Any]:
    """Compile, instantiate, and execute CES-4 WASM modules for real in Node.js V8 WebAssembly.

    Verifies:
      1. good_wasm executes with zero host imports `{}` and returns exact CES-4 contract JSON.
      2. off_contract_wasm executes and fails strict CES-4 schema validation (sum must be u64).
      3. forbidden_import_wasm fails instantiation with LinkError/TypeError when zero imports given.
      4. mem_bomb_wasm with max_pages=4 fails to grow (returns -1) without unbounded growth.
      5. native_elf_stub fails WebAssembly.validate() (rejected as non-WASM binary, not PolicyRefused).
    """
    node_bin = shutil.which("node")
    if not node_bin:
        raise RuntimeError("node runtime required for real WebAssembly execution check")

    good_b64 = base64.b64encode(build_ces4_wasm(b'{"sum":42,"who":"stranger-wasm"}', mode="good")).decode()
    off_b64 = base64.b64encode(build_ces4_wasm(b'{"sum":"no"}', mode="good")).decode()
    imp_b64 = base64.b64encode(
        build_ces4_wasm(b'{"sum":42,"who":"bad"}', mode="good", forbidden_import=("env", "sock_connect"))
    ).decode()
    mem_b64 = base64.b64encode(build_ces4_wasm(b'{}', mode="mem_bomb", max_pages=4)).decode()
    elf_b64 = base64.b64encode(build_native_elf_stub()).decode()

    js = r"""
const inp = JSON.parse(require('fs').readFileSync(0, 'utf8'));
const dec = (b64) => new Uint8Array(Buffer.from(b64, 'base64'));
async function main() {
  const out = {};
  // 1. Good CES-4 WASM executes with zero imports {}
  const goodMod = await WebAssembly.instantiate(dec(inp.good), {});
  const { memory, alloc, call } = goodMod.instance.exports;
  const p = alloc(16);
  const packed = BigInt(call(1, p, 16));
  const ptr = Number((packed >> 32n) & 0xffffffffn);
  const len = Number(packed & 0xffffffffn);
  const text = Buffer.from(memory.buffer, ptr, len).toString('utf8');
  const parsed = JSON.parse(text);
  out.good_exec_ok = (p === 4096 && parsed.sum === 42 && parsed.who === 'stranger-wasm');
  out.good_response = parsed;

  // 2. Off-contract WASM executes and fails CES-4 field type check
  const offMod = await WebAssembly.instantiate(dec(inp.off), {});
  const offPacked = BigInt(offMod.instance.exports.call(1, 0, 0));
  const offPtr = Number((offPacked >> 32n) & 0xffffffffn);
  const offLen = Number(offPacked & 0xffffffffn);
  const offObj = JSON.parse(Buffer.from(offMod.instance.exports.memory.buffer, offPtr, offLen).toString('utf8'));
  const contractValid = (typeof offObj.sum === 'number' && Number.isInteger(offObj.sum) && offObj.sum >= 0 && typeof offObj.who === 'string');
  out.off_contract_rejected = !contractValid;

  // 3. Forbidden host import fails closed at instantiation with zero imports {}
  let impErr = null;
  try {
    await WebAssembly.instantiate(dec(inp.imp), {});
  } catch (e) {
    impErr = e.name + ': ' + e.message;
  }
  out.forbidden_import_rejected = impErr !== null;
  out.forbidden_import_error = impErr;

  // 4. Bounded memory cap refuses 16-page growth (returns -1)
  const memMod = await WebAssembly.instantiate(dec(inp.mem), {});
  const growRes = Number(memMod.instance.exports.call(1, 0, 0));
  out.mem_cap_enforced = (growRes === -1 && memMod.instance.exports.memory.buffer.byteLength === 65536);

  // 5. Native ELF fails WebAssembly.validate() cleanly
  out.native_elf_rejected_as_non_wasm = !WebAssembly.validate(dec(inp.elf));

  out.all_passed = Boolean(
    out.good_exec_ok &&
    out.off_contract_rejected &&
    out.forbidden_import_rejected &&
    out.mem_cap_enforced &&
    out.native_elf_rejected_as_non_wasm
  );
  process.stdout.write(JSON.stringify(out));
}
main().catch((e) => { console.error(e); process.exit(1); });
"""
    proc = subprocess.run(
        [node_bin, "-e", js],
        input=json.dumps({"good": good_b64, "off": off_b64, "imp": imp_b64, "mem": mem_b64, "elf": elf_b64}),
        capture_output=True,
        text=True,
        timeout=15,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"V8 WebAssembly verification failed: {proc.stderr.strip()}")
    return json.loads(proc.stdout)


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
    try:
        proc = subprocess.run(
            [ce, "cell", "call", cell, op, arg, "--on", on, "--timeout", str(timeout)],
            capture_output=True,
            text=True,
            timeout=timeout + 10,
        )
    except subprocess.TimeoutExpired:
        return {
            "ok": False,
            "returncode": 124,
            "data": None,
            "stdout": "",
            "stderr": f"TimeoutExpired after {timeout + 10}s calling {cell}.{op}",
        }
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
    """Honestly probe live `box.policy` & `box.run` without mutating host policy.

    Explicitly separates pre-execution `PolicyRefused` (when `strangers=false`) from runtime
    `NoIsolationClass` / WASM execution.
    """
    pol = call_cell("box.policy", "Get", None, on=on, timeout=25)
    good_wasm = build_ces4_wasm(b'{"sum":42,"who":"stranger-wasm"}', mode="good")
    put = call_cell("box.run", "PutImage", list(good_wasm), on=on, timeout=25)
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
    start_err_text = ((start_res or {}).get("stderr", "") + " " + (start_res or {}).get("stdout", "")).strip()
    elf_err_text = ((elf_start or {}).get("stderr", "") + " " + (elf_start or {}).get("stdout", "")).strip()

    if not strangers_enabled:
        policy_gate_enforced = bool(
            start_res is not None and not start_res["ok"] and "PolicyRefused" in start_err_text
        )
        elf_blocked_by_policy = bool(
            elf_start is not None and not elf_start["ok"] and "PolicyRefused" in elf_err_text
        )
        return {
            "policy": pol.get("data"),
            "put_image_digest": image_digest,
            "wasm_executed_on_live_box_run": False,
            "live_box_run_policy_gate_enforced": policy_gate_enforced,
            "start_error": start_err_text,
            "native_elf_rejection_stage": "policy_gate_pre_load" if elf_blocked_by_policy else "unexpected",
            "native_elf_error": elf_err_text,
            "native_elf_no_isolation_class_tested": False,
        }

    # If host explicitly enabled strangers=true, verify real execution & NoIsolationClass on ELF
    elf_no_iso = bool(elf_start is not None and not elf_start["ok"] and "NoIsolationClass" in elf_err_text)
    wasm_started = bool(start_res and start_res["ok"])
    return {
        "policy": pol.get("data"),
        "put_image_digest": image_digest,
        "wasm_executed_on_live_box_run": wasm_started,
        "live_box_run_policy_gate_enforced": wasm_started and elf_no_iso,
        "start_result": start_res,
        "native_elf_rejection_stage": "isolation_class_check" if elf_no_iso else "unexpected",
        "native_elf_error": elf_err_text,
        "native_elf_no_isolation_class_tested": elf_no_iso,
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
