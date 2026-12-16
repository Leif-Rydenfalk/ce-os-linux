"""ce-pipe VerifiedLoop template: App-Level CE-Net Capability Mesh, Stranger Isolation & .cell Economy Soak (w27).

Runnable directly via:
    ce-pipe run /home/asdfghj/dev/ce-os-linux/app-mesh/ce_pipe_soak.py --json
    ce-pipe run /home/asdfghj/dev/ce-os-linux/app-mesh/ce_pipe_soak.py --live --json

Objectively grades 5 live/adversarial dimensions (0-100, zero bare `assert` under `python3 -O`):
  1. ce_net_mesh_probes (20 pts): live HealthOp/Verify across core ce-net cells on 127.0.0.1
  2. app_cap_mesh_soak (20 pts): real ce-iam per-app grants, bound ce-pop-v1, cross-instance
     3-level revocation, lost-update prevention, and unbroken linear audit.jsonl reload
  3. stranger_isolation_soak (20 pts): real V8 WebAssembly CES-4 execution + honest live box.run
     policy gate + live 5/5 compute.job bwrap+scope adversarial escape probes
  4. economy_cell_soak (25 pts): ephemeral economy-cell/server.py HTTP 403/200/409 PoP replay
     cache, live cross-instance revocation, dual-Ed25519 attested settlement, two-instance
     double-spend refusal, signed checkpoint truncation & forged-row detection
  5. usbc_preflash_soak (15 pts): one-boot-verify.py positive + negative tamper/vmlinuz/initrd checks
"""

from __future__ import annotations

import datetime
import hashlib
import json
import os
from pathlib import Path
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from typing import Any, Optional

_HERE = Path(__file__).resolve().parent
_ROOT = _HERE.parent
_CE_PIPELINE_REPO = Path.home() / "dev/ce-pipeline"
for _p in (str(_HERE), str(_ROOT / "economy-cell"), str(_CE_PIPELINE_REPO)):
    if _p not in sys.path:
        sys.path.insert(0, _p)

from app_cap_mesh import AppIdentity, AppMeshBroker  # noqa: E402
from ce_pipeline import RunContext, VerifiedLoop  # noqa: E402
from ledger import (  # noqa: E402
    ComputeEconomyLedger,
    LedgerError,
    attest_work_receipt,
    canonical_json,
    sign_work_receipt,
)
from one_boot_verify_bridge import run_preflash_strict  # noqa: E402
from server import start_server  # noqa: E402
from stranger_runner import (  # noqa: E402
    call_cell,
    probe_live_box_run_policy,
    run_live_bwrap_adversarial_suite,
    verify_ces4_wasm_runtime,
)

DEFAULT_SOAK_MD = _HERE / "SOAK-SCORES.md"
NO_PROXY = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def _probe_ce_net_cells(on: str = "127.0.0.1") -> dict[str, Any]:
    checks = [
        ("box.policy", "HealthOp"),
        ("box.run", "HealthOp"),
        ("box.meter", "HealthOp"),
        ("cap.admit", "HealthOp"),
        ("cap.mint", "HealthOp"),
        ("cap.ledger", "Verify"),
        ("compute.job", "HealthOp"),
        ("usage.meter", "HealthOp"),
    ]
    results: list[dict[str, Any]] = []
    for cell, op in checks:
        t0 = time.monotonic()
        res = call_cell(cell, op, None, on=on, timeout=20)
        ms = round((time.monotonic() - t0) * 1000.0, 1)
        data = res.get("data") or {}
        ok = bool(res["ok"] and isinstance(data, dict) and data.get("ok") is True)
        results.append({"cell": cell, "op": op, "ok": ok, "ms": ms})
    passed = sum(1 for r in results if r["ok"])
    total = len(results)
    score = round(20.0 * passed / max(1, total), 2)
    return {
        "score": score,
        "max_score": 20.0,
        "passed": passed,
        "total": total,
        "failed": [f"{r['cell']}.{r['op']}" for r in results if not r["ok"]],
        "probes": results,
    }


def _soak_app_cap_mesh() -> dict[str, Any]:
    failures: list[str] = []
    with tempfile.TemporaryDirectory() as td:
        root = Path(td)
        ctrl = AppIdentity("soak-ctrl", root / "ctrl")
        lap1 = AppIdentity("soak-lap1", root / "lap1")
        lap2 = AppIdentity("soak-lap2", root / "lap2")
        a1 = AppIdentity("soak-a1", root / "a1")
        a2 = AppIdentity("soak-a2", root / "a2")
        a3 = AppIdentity("soak-a3", root / "a3")
        sd = root / "broker-state"

        srv = AppMeshBroker(ctrl, state_dir=sd, allow_offline_local_revocation=True)
        op = AppMeshBroker(ctrl, state_dir=sd, allow_offline_local_revocation=True)
        g1 = srv.issue_profile_grant("stranger.wasm", a1, lap1)
        g2 = srv.attenuate_grant(a1, g1, a2, ["box.run:call"], expires_in=600)
        g3 = srv.attenuate_grant(a2, g2, a3, ["box.run:call"], expires_in=300)

        if not srv.authorize_call(lap1, a3, g3["token"], "box.run:call")["allowed"]:
            failures.append("valid_3level_g3_denied")
        if srv.authorize_call(lap2, a3, g3["token"], "box.run:call")["allowed"]:
            failures.append("cross_laptop_replay_allowed")
        if srv.authorize_call(lap1, a3, g3["token"], "compute.job:run")["allowed"]:
            failures.append("cross_action_escalation_allowed")

        # Cross-instance revocation + stripped dict + lost-update prevention + audit chain reload
        op.revoke_grant(g1["token"], reason="soak-op-revoke")
        if srv.authorize_call(lap1, a3, {"token": g3["token"]}, "box.run:call")["allowed"]:
            failures.append("cross_instance_revoked_g3_allowed")
        gx = srv.issue_profile_grant("defab.llm", a1, lap1)
        srv.revoke_grant(gx["token"], reason="soak-srv-revoke")
        if len(srv.current_revocations()) != 2:
            failures.append("revocation_lost_update")
        fresh = AppMeshBroker(ctrl, state_dir=sd, allow_offline_local_revocation=True)
        ok_chain, rows = fresh.verify_audit_chain()
        if not ok_chain or rows < 5:
            failures.append("audit_chain_invalid_after_reload")
        if fresh.authorize_call(lap1, a3, g3["token"], "box.run:call")["allowed"]:
            failures.append("revoked_g3_allowed_after_restart")

    score = 20.0 if not failures else max(0.0, 20.0 - 5.0 * len(failures))
    return {"score": score, "max_score": 20.0, "ok": len(failures) == 0, "failures": failures}


def _soak_stranger_isolation() -> dict[str, Any]:
    failures: list[str] = []
    wasm_res = verify_ces4_wasm_runtime()
    if not wasm_res.get("all_passed"):
        failures.append("v8_wasm_execution_failed")
    box_res = probe_live_box_run_policy(on="127.0.0.1")
    if not box_res.get("live_box_run_policy_gate_enforced"):
        failures.append("live_box_run_policy_gate_failed")
    bwrap_res = run_live_bwrap_adversarial_suite(on="127.0.0.1")
    if not bwrap_res.get("all_passed"):
        failures.append(f"bwrap_scope_failed:{bwrap_res.get('passed_count')}/{bwrap_res.get('total')}")
    score = 20.0 if not failures else max(0.0, 20.0 - 7.0 * len(failures))
    return {
        "score": score,
        "max_score": 20.0,
        "ok": len(failures) == 0,
        "failures": failures,
        "v8_wasm_ok": bool(wasm_res.get("all_passed")),
        "live_box_run_policy_gate_enforced": bool(box_res.get("live_box_run_policy_gate_enforced")),
        "live_bwrap_passed": f"{bwrap_res.get('passed_count')}/{bwrap_res.get('total')}",
    }


def _http_post(port: int, path: str, raw: bytes, headers: dict[str, str]) -> int:
    req = urllib.request.Request(f"http://127.0.0.1:{port}{path}", data=raw, headers=headers, method="POST")
    try:
        with NO_PROXY.open(req, timeout=10) as r:
            r.read()
            return r.status
    except urllib.error.HTTPError as e:
        e.read()
        return e.code


def _soak_economy_cell() -> dict[str, Any]:
    failures: list[str] = []
    with tempfile.TemporaryDirectory() as td:
        root = Path(td)
        srv, led_id, _, ledger = start_server(root / "svc", port=0, allow_offline_local_revocation=True)
        port = srv.server_address[1]
        t = threading.Thread(target=srv.serve_forever, daemon=True)
        t.start()
        try:
            admin = AppIdentity("soak-admin", root / "admin")
            worker = AppIdentity("soak-worker", root / "worker")
            attester = AppIdentity("soak-attester", root / "attester")
            grant = led_id.mint_app_grant(
                admin.node_id,
                [
                    "economy.admin:register",
                    "economy.treasury:mint",
                    "economy.escrow:lock",
                    "economy.receipt:settle",
                    "economy.payout:approve",
                ],
                led_id.node_id,
            )

            def signed_post(path: str, payload: dict, action: str) -> tuple[int, bytes, dict[str, str]]:
                raw = json.dumps(payload).encode("utf-8")
                pop = admin.sign_pop(action=action, target_node_id=led_id.node_id, method="POST", path=path, body=raw)
                hdr = {
                    "Content-Type": "application/json",
                    "X-CE-Token": grant["token"],
                    "X-CE-Requester": admin.node_id,
                    "X-CE-Pop-Msg": pop["pop_msg"],
                    "X-CE-Pop-Sig": pop["pop_sig"],
                }
                return _http_post(port, path, raw, hdr), raw, hdr

            # 1. Unauthenticated mint -> 403
            if _http_post(port, "/ops/mint", b'{"account":"x","amount":1}', {"Content-Type": "application/json"}) != 403:
                failures.append("unauth_mint_not_403")

            # 2. Register, mint, PoP replay -> 409
            s_reg_w, _, _ = signed_post("/ops/worker/register", {"node_id": worker.node_id}, "economy.admin:register")
            s_reg_a, _, _ = signed_post("/ops/attester/register", {"node_id": attester.node_id}, "economy.admin:register")
            s_mint, raw_m, hdr_m = signed_post("/ops/mint", {"account": "client:soak", "amount": 1000}, "economy.treasury:mint")
            if (s_reg_w, s_reg_a, s_mint) != (200, 200, 200):
                failures.append(f"setup_http_failed:{s_reg_w},{s_reg_a},{s_mint}")
            if _http_post(port, "/ops/mint", raw_m, hdr_m) != 409:
                failures.append("pop_replay_not_409")

            # 3. Lock escrow + settle dual-Ed25519 attested receipt + verify multi-instance refusal
            s_lock, _, _ = signed_post(
                "/ops/escrow/lock", {"client_account": "client:soak", "job_id": "soak-j1", "max_credits": 200}, "economy.escrow:lock"
            )
            rc = attest_work_receipt(
                sign_work_receipt(
                    {"job_id": "soak-j1", "worker_node_id": worker.node_id, "isolation": "W", "fuel_units": 100, "ok": True},
                    worker,
                ),
                attester,
            )
            s_settle, _, _ = signed_post("/ops/receipt/settle", {"receipt": rc}, "economy.receipt:settle")
            if (s_lock, s_settle) != (200, 200):
                failures.append(f"settle_http_failed:{s_lock},{s_settle}")

            # 4. Malformed non-dict receipt -> 400
            s_bad, _, _ = signed_post("/ops/receipt/settle", {"receipt": 5}, "economy.receipt:settle")
            if s_bad != 400:
                failures.append(f"malformed_receipt_not_400:{s_bad}")

            # 5. Live cross-instance revocation -> 403
            op_broker = AppMeshBroker(led_id, state_dir=root / "svc/broker", allow_offline_local_revocation=True)
            op_broker.revoke_grant(grant["token"], reason="soak-revoke-admin")
            s_rev, _, _ = signed_post("/ops/mint", {"account": "client:soak", "amount": 5}, "economy.treasury:mint")
            if s_rev != 403:
                failures.append(f"revoked_http_not_403:{s_rev}")

            # 6. Multi-instance double-spend, signed checkpoint truncation & forged-row rejection
            jp = root / "svc/ledger.jsonl"
            l2 = ComputeEconomyLedger(journal_path=jp, authorizer=lambda c, r: True, ledger_identity=led_id)
            try:
                l2.settle_receipt("soak", rc)
                failures.append("multi_instance_double_settle_allowed")
            except LedgerError as exc:
                if exc.code != "EscrowClosed":
                    failures.append(f"unexpected_double_settle_code:{exc.code}")

            lines = jp.read_text(encoding="utf-8").splitlines()
            # Truncation rollback check on copy
            trunc_dir = root / "trunc"
            trunc_dir.mkdir()
            (trunc_dir / "ledger.jsonl").write_text("\n".join(lines[:-1]) + "\n", encoding="utf-8")
            (trunc_dir / "ledger.jsonl.checkpoint.json").write_text(
                (root / "svc/ledger.jsonl.checkpoint.json").read_text(encoding="utf-8"), encoding="utf-8"
            )
            try:
                ComputeEconomyLedger(journal_path=trunc_dir / "ledger.jsonl", authorizer=lambda c, r: True, ledger_identity=led_id)
                failures.append("truncation_not_detected")
            except LedgerError as exc:
                if exc.code != "JournalTruncated":
                    failures.append(f"unexpected_trunc_code:{exc.code}")

            # Forged-row append check on copy
            forge_dir = root / "forge"
            forge_dir.mkdir()
            last = json.loads(lines[-1])
            forged = {
                "seq": len(lines) + 1, "at": 1, "kind": "mint", "actor": "nobody",
                "entries": [{"account": "attacker", "delta": 10**9}], "meta": {"reason": "forged"},
                "prev": last["hash"],
            }
            forged["hash"] = hashlib.sha256(canonical_json(forged)).hexdigest()
            (forge_dir / "ledger.jsonl").write_text("\n".join(lines) + "\n" + json.dumps(forged) + "\n", encoding="utf-8")
            (forge_dir / "ledger.jsonl.checkpoint.json").write_text(
                (root / "svc/ledger.jsonl.checkpoint.json").read_text(encoding="utf-8"), encoding="utf-8"
            )
            try:
                ComputeEconomyLedger(journal_path=forge_dir / "ledger.jsonl", authorizer=lambda c, r: True, ledger_identity=led_id)
                failures.append("forged_append_not_detected")
            except LedgerError:
                pass
        finally:
            srv.shutdown()
            srv.server_close()

    score = 25.0 if not failures else max(0.0, 25.0 - 5.0 * len(failures))
    return {"score": score, "max_score": 25.0, "ok": len(failures) == 0, "failures": failures}


def _soak_usbc_preflash() -> dict[str, Any]:
    failures: list[str] = []
    rel_env = os.environ.get("DEFAB_RELEASE_DIR")
    man_env = os.environ.get("DEFAB_MANIFEST")
    vm_env = os.environ.get("DEFAB_VMLINUZ")
    initrd_env = os.environ.get("DEFAB_INITRD")
    mode = "real-release" if (rel_env and man_env) else "synthetic-self-test"

    if rel_env and man_env:
        res = run_preflash_strict(
            Path(rel_env),
            Path(man_env),
            vmlinuz_path=Path(vm_env) if vm_env else None,
            initrd_path=Path(initrd_env) if initrd_env else None,
        )
        if res.get("safe_to_flash") is not True:
            failures.append(f"real_preflash_failed:{res.get('failures')}")
        max_mode_score = 15.0
    else:
        # Synthetic self-test honestly caps at 12.0/15.0 so full 15/15 credit requires real release media!
        max_mode_score = 12.0
        with tempfile.TemporaryDirectory() as td:
            rd = Path(td)
            (rd / "layers").mkdir()
            inputs: dict[str, str] = {}
            for i in range(5):
                p = rd / "layers" / f"l{i}.squashfs"
                p.write_bytes(f"soak-layer-{i}".encode())
                inputs[f"layers/l{i}.squashfs"] = hashlib.sha256(p.read_bytes()).hexdigest()
            kern = rd / "vmlinuz"
            kern.write_bytes(b"GOOD-KERNEL-SOAK")
            kern_sha = hashlib.sha256(kern.read_bytes()).hexdigest()
            inputs["vmlinuz"] = kern_sha

            initrd = rd / "initrd.img"
            initrd.write_bytes(b"GOOD-INITRD-SOAK")
            initrd_sha = hashlib.sha256(initrd.read_bytes()).hexdigest()
            inputs["initrd.img"] = initrd_sha

            man = rd / "manifest.json"
            man.write_text(
                json.dumps(
                    {
                        "build": "soak-test",
                        "inputs": inputs,
                        "verified": [
                            f"checked vmlinuz {kern.stat().st_size} {kern_sha}",
                            f"checked initrd.img {initrd.stat().st_size} {initrd_sha}",
                        ],
                    }
                ),
                encoding="utf-8",
            )

            good = run_preflash_strict(rd, man, vmlinuz_path=kern, initrd_path=initrd)
            if good.get("safe_to_flash") is not True:
                failures.append(f"synthetic_good_preflash_failed:{good.get('failures')}")

            # Tamper initrd.img -> MUST fail closed
            initrd.write_bytes(b"EVIL-INITRD")
            bad_initrd = run_preflash_strict(rd, man, vmlinuz_path=kern, initrd_path=initrd)
            if bad_initrd.get("safe_to_flash") is not False:
                failures.append("tampered_initrd_passed")
            initrd.write_bytes(b"GOOD-INITRD-SOAK")

            # Malformed uppercase `checked initrd.img` line in verified -> MUST fail closed
            man_bad_verified = rd / "manifest-bad-verified.json"
            man_bad_verified.write_text(
                json.dumps(
                    {
                        "build": "soak-test",
                        "inputs": {k: v for k, v in inputs.items() if k != "initrd.img"},
                        "verified": [f"checked initrd.img {initrd.stat().st_size} {initrd_sha.upper()}"],
                    }
                ),
                encoding="utf-8",
            )
            bad_ver = run_preflash_strict(rd, man_bad_verified, vmlinuz_path=kern)
            if bad_ver.get("safe_to_flash") is not False:
                failures.append("malformed_verified_initrd_line_passed")

            # Tamper vmlinuz -> MUST fail closed
            kern.write_bytes(b"EVIL-KERNEL")
            bad_kern = run_preflash_strict(rd, man, vmlinuz_path=kern, initrd_path=initrd)
            if bad_kern.get("safe_to_flash") is not False:
                failures.append("tampered_vmlinuz_passed")

            # Omit vmlinuz from manifest -> MUST fail closed
            inputs_no_vm = {k: v for k, v in inputs.items() if k != "vmlinuz"}
            man.write_text(json.dumps({"build": "soak-test", "inputs": inputs_no_vm}), encoding="utf-8")
            missing_digest = run_preflash_strict(rd, man, vmlinuz_path=kern, initrd_path=initrd)
            if missing_digest.get("safe_to_flash") is not False:
                failures.append("missing_vmlinuz_digest_passed")

    score = max_mode_score if not failures else max(0.0, max_mode_score - 5.0 * len(failures))
    return {"score": score, "max_score": 15.0, "mode": mode, "ok": len(failures) == 0, "failures": failures}


def append_soak_score(md_path: Path, run_id: str, report: dict[str, Any]) -> Path:
    md_path.parent.mkdir(parents=True, exist_ok=True)
    ts = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%d %H:%M:%SZ")
    if not md_path.exists():
        md_path.write_text(
            "# [neon] Defab App-Mesh, Isolation & `.cell` Economy Soak Scores\n\n"
            "| Timestamp (UTC) | Run ID | Mesh (20) | CapMesh (20) | Isolation (20) | Economy (25) | Preflash (15) | Total (100) | Elapsed (s) | Notes |\n"
            "|---|---|---:|---:|---:|---:|---:|---:|---:|---|\n",
            encoding="utf-8",
        )
    d = report["dimensions"]
    preflash_mode = d["usbc_preflash_soak"].get("mode", "unknown")
    default_note = (
        "All mesh, capability, isolation, economy & real-release preflash checks passed"
        if preflash_mode == "real-release"
        else "All live mesh/cap/isolation/economy checks passed; preflash ran in synthetic-self-test mode (capped 12/15; pass DEFAB_RELEASE_DIR+DEFAB_MANIFEST for 15/15)"
    )
    notes = report["critique"] or default_note
    row = (
        f"| {ts} | `{run_id}` | {d['ce_net_mesh_probes']['score']:.1f} | "
        f"{d['app_cap_mesh_soak']['score']:.1f} | {d['stranger_isolation_soak']['score']:.1f} | "
        f"{d['economy_cell_soak']['score']:.1f} | {d['usbc_preflash_soak']['score']:.1f} (`{preflash_mode}`) | "
        f"**{report['grade']:.1f}** | {report['elapsed_s']:.2f} | {notes} |\n"
    )
    with md_path.open("a", encoding="utf-8") as f:
        f.write(row)
    return md_path


def run_soak_once() -> dict[str, Any]:
    t0 = time.monotonic()
    dims = {
        "ce_net_mesh_probes": _probe_ce_net_cells(),
        "app_cap_mesh_soak": _soak_app_cap_mesh(),
        "stranger_isolation_soak": _soak_stranger_isolation(),
        "economy_cell_soak": _soak_economy_cell(),
        "usbc_preflash_soak": _soak_usbc_preflash(),
    }
    grade = round(sum(d["score"] for d in dims.values()), 1)
    all_failures = [
        f"{name}:{f}"
        for name, d in dims.items()
        for f in (d.get("failures") or d.get("failed") or [])
    ]
    critique = "; ".join(all_failures)
    return {
        "grade": grade,
        "ok": grade >= 90.0 and len(all_failures) == 0,
        "critique": critique,
        "elapsed_s": round(time.monotonic() - t0, 2),
        "dimensions": dims,
    }


def build_pipeline(soak_md: Path = DEFAULT_SOAK_MD) -> VerifiedLoop:
    def execute(ctx: RunContext, inp: Any, iteration: int, critique: str) -> dict[str, Any]:
        report = run_soak_once()
        written = False
        if ctx.live or str(soak_md) != str(DEFAULT_SOAK_MD):
            append_soak_score(soak_md, ctx.run_id, report)
            written = True
        return {**report, "soak_md": str(soak_md), "soak_written": written}

    def verify(ctx: RunContext, out: dict[str, Any]) -> dict[str, Any]:
        return {
            "ok": bool(out.get("ok")),
            "grade": float(out.get("grade", 0.0)),
            "critique": str(out.get("critique", "")),
        }

    return VerifiedLoop(
        name="defab_app_mesh_economy_soak",
        role="datacenter-mesh-soak-grader",
        execute=execute,
        verify=verify,
        min_grade=90.0,
        max_iters=2,
        primary="agy",
        fallback="claude",
        handoff_to="ruler-neon",
    )
