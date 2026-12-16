#!/usr/bin/env python3
"""Simulated 50-Laptop Fleet Verification Harness + Live Host Isolation & Pre-Flash Proof (w16).

Hardened against w8 scrutiny Defect D7:
- ZERO bare `assert` statements for security/correctness gates: every invariant uses explicit
  `if not ...: raise RuntimeError(...)` so `python3 -O` CANNOT bypass any check!
- `--skip-preflash` explicitly marks `partial_skipped_preflash: True` and `all_green: False`
  (never emits `all_green: True` when preflash was skipped).
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import sys
import tempfile
import time
from typing import Optional

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "app-mesh"))
sys.path.insert(0, str(ROOT / "economy-cell"))

from app_cap_mesh import AppIdentity, AppMeshBroker  # noqa: E402
from ledger import (  # noqa: E402
    CeIamAuthorizer,
    ComputeEconomyLedger,
    LedgerError,
    PopReplayCache,
    attest_work_receipt,
    sign_work_receipt,
)
from one_boot_verify_bridge import run_preflash_strict  # noqa: E402
from stranger_runner import (  # noqa: E402
    probe_live_box_run_policy,
    run_live_bwrap_adversarial_suite,
    verify_ces4_wasm_runtime,
)


def _require(condition: bool, message: str) -> None:
    """Enforcement helper immune to `python3 -O` (unlike bare `assert`)."""
    if not condition:
        raise RuntimeError(message)


def run_fleet_verification(
    fleet_size: int = 50,
    release_dir: Optional[Path] = None,
    manifest_path: Optional[Path] = None,
    vmlinuz_path: Optional[Path] = None,
    initrd_path: Optional[Path] = None,
    skip_preflash: bool = False,
) -> dict:
    t0 = time.monotonic()
    summary: dict = {
        "execution_mode": "simulated-50-laptop-fleet-with-live-host-probes",
        "fleet_size": fleet_size,
        "started_at": int(time.time()),
    }

    # 1. Strict pre-flash verification (NO silent skip, immune to python3 -O!)
    if not skip_preflash:
        if release_dir is None or manifest_path is None:
            raise ValueError("--release-dir and --manifest are required unless --skip-preflash is explicitly set")
        preflash = run_preflash_strict(
            release_dir, manifest_path, vmlinuz_path=vmlinuz_path, initrd_path=initrd_path
        )
        summary["preflash"] = preflash
        _require(preflash.get("safe_to_flash") is True, f"Preflash FAILED: {preflash.get('failures')}")
    else:
        summary["preflash"] = {"skipped_explicitly": True}
        summary["partial_skipped_preflash"] = True

    # 2. Live host probes + real V8 WebAssembly execution (100% honest reporting)
    wasm_res = verify_ces4_wasm_runtime()
    box_res = probe_live_box_run_policy(on="127.0.0.1")
    bwrap_res = run_live_bwrap_adversarial_suite(on="127.0.0.1")

    summary["real_v8_wasm_execution"] = wasm_res
    summary["live_box_run_policy_gate"] = {
        "put_image_digest": box_res["put_image_digest"],
        "live_box_run_policy_gate_enforced": box_res["live_box_run_policy_gate_enforced"],
        "wasm_executed_on_live_box_run": box_res["wasm_executed_on_live_box_run"],
        "native_elf_rejection_stage": box_res["native_elf_rejection_stage"],
        "policy_strangers": (box_res.get("policy") or {}).get("strangers"),
    }
    summary["live_bwrap_scope"] = {
        "all_passed": bwrap_res["all_passed"],
        "passed_count": bwrap_res["passed_count"],
        "total": bwrap_res["total"],
    }
    _require(wasm_res.get("all_passed") is True, f"Real V8 WASM execution failed: {wasm_res}")
    _require(box_res.get("live_box_run_policy_gate_enforced") is True, f"Live box.run policy gate failed: {box_res}")
    _require(bwrap_res.get("all_passed") is True, f"Live bwrap+scope escape suite failed: {bwrap_res}")

    # 3. Simulated 50-laptop onboarding with REAL ce-iam Ed25519 identities & durable revocation
    with tempfile.TemporaryDirectory() as td:
        base = Path(td)
        controller = AppIdentity("defab-controller", base / "controller")
        ledger_id = AppIdentity("economy-ledger", base / "ledger-iam")
        attester_id = AppIdentity("host-attester", base / "attester-iam")
        human_leif = AppIdentity("human-leif", base / "human-leif")
        app_llm = AppIdentity("app-defab-llm", base / "app-llm")
        app_compute = AppIdentity("app-defab-compute", base / "app-compute")
        app_stranger = AppIdentity("app-stranger-wasm", base / "app-stranger")
        app_stranger_l2 = AppIdentity("app-stranger-l2", base / "app-stranger-l2")
        app_stranger_l3 = AppIdentity("app-stranger-l3", base / "app-stranger-l3")

        broker_dir = base / "broker-state"
        broker = AppMeshBroker(controller, state_dir=broker_dir, allow_offline_local_revocation=True)

        laptops: list[AppIdentity] = []
        grants_by_laptop: dict[str, dict[str, dict]] = {}
        unique_ids: set[str] = set()

        for i in range(1, fleet_size + 1):
            lid = f"defab-laptop-{i:02d}"
            l_dir = base / lid
            lap = AppIdentity(lid, l_dir)
            lap_reboot = AppIdentity(lid, l_dir)
            _require(lap.node_id == lap_reboot.node_id, f"Identity drifted across reload for {lid}")
            unique_ids.add(lap.node_id)
            laptops.append(lap)
            grants_by_laptop[lap.node_id] = {
                "defab.llm": broker.issue_profile_grant("defab.llm", app_llm, lap),
                "defab.compute": broker.issue_profile_grant("defab.compute", app_compute, lap),
                "stranger.wasm": broker.issue_profile_grant("stranger.wasm", app_stranger, lap),
            }

        _require(len(unique_ids) == fleet_size, "Duplicate laptop node_id generated")

        l1, l2, l50 = laptops[0], laptops[1], laptops[-1]
        _require(
            broker.authorize_call(l1, app_compute, grants_by_laptop[l1.node_id]["defab.compute"]["token"], "compute.job:run")["allowed"],
            "Valid compute.job:run grant denied",
        )
        _require(
            not broker.authorize_call(l1, app_llm, grants_by_laptop[l1.node_id]["defab.llm"]["token"], "compute.job:run")["allowed"],
            "Cross-app escalation not blocked",
        )
        _require(
            not broker.authorize_call(l2, app_compute, grants_by_laptop[l1.node_id]["defab.compute"]["token"], "compute.job:run")["allowed"],
            "Cross-laptop grant replay not blocked",
        )
        _require(
            not broker.authorize_call(l1, app_stranger, grants_by_laptop[l1.node_id]["defab.llm"]["token"], "defab.llm:infer")["allowed"],
            "Stolen bearer token not blocked",
        )

        # Cross-instance 3-level revocation test
        broker_op = AppMeshBroker(controller, state_dir=broker_dir, allow_offline_local_revocation=True)
        g1 = grants_by_laptop[l50.node_id]["stranger.wasm"]
        g2 = broker.attenuate_grant(app_stranger, g1, app_stranger_l2, ["box.run:call"], expires_in=600, max_credits=100)
        g3 = broker.attenuate_grant(app_stranger_l2, g2, app_stranger_l3, ["box.run:call"], expires_in=300, max_credits=50)
        _require(broker.authorize_call(l50, app_stranger_l3, g3["token"], "box.run:call")["allowed"], "Valid g3 denied")
        broker_op.revoke_grant(g1["token"], reason="fleet-rotation-3level-test")
        # Running broker MUST immediately see broker_op's revocation under flock!
        _require(
            not broker.authorize_call(l50, app_stranger_l3, {"token": g3["token"]}, "box.run:call")["allowed"],
            "Running broker failed to observe cross-instance revocation",
        )
        audit_ok, audit_rows = broker.verify_audit_chain()
        _require(audit_ok, "AppMeshBroker audit chain integrity failed")

        # 4. Run distributed jobs through fail-closed CeIamAuthorizer + Ed25519 + Attester + Signed Journal Ledger
        ledger_journal = base / "economy.jsonl"
        replay_cache = PopReplayCache(cache_path=base / "pop-replay.json")
        auth = CeIamAuthorizer(
            ledger_id,
            broker=broker,
            replay_cache=replay_cache,
            allow_offline_local_revocation=True,
        )
        ledger = ComputeEconomyLedger(
            journal_path=ledger_journal,
            authorizer=auth,
            ledger_identity=ledger_id,
        )

        ctrl_grant = ledger_id.mint_app_grant(
            controller.node_id,
            [
                "economy.admin:register",
                "economy.treasury:mint",
                "economy.escrow:lock",
                "economy.receipt:settle",
                "economy.escrow:slash",
            ],
            ledger_id.node_id,
        )
        human_grant = ledger_id.mint_app_grant(human_leif.node_id, ["economy.payout:approve"], ledger_id.node_id)
        stranger_ro_grant = ledger_id.mint_app_grant(app_stranger.node_id, ["economy.balance:read"], ledger_id.node_id)

        def cap(actor: AppIdentity, grant: dict, action: str) -> dict:
            return {
                "requester": actor.node_id,
                "token": grant["token"],
                "pop": actor.sign_pop(action=action, target_node_id=ledger_id.node_id),
            }

        ledger.register_attester(cap(controller, ctrl_grant, "economy.admin:register"), attester_id.node_id)
        for lap in laptops:
            ledger.register_worker(cap(controller, ctrl_grant, "economy.admin:register"), lap.node_id)

        ledger.mint_credits(cap(controller, ctrl_grant, "economy.treasury:mint"), "client:nairobi-enterprise", 500_000)

        workloads = [
            ("W", {"fuel_units": 40, "cpu_ms": 0, "completion_tokens": 0}),
            ("bwrap+scope", {"fuel_units": 0, "cpu_ms": 450, "completion_tokens": 0}),
            ("bwrap+scope", {"fuel_units": 0, "cpu_ms": 120, "completion_tokens": 35}),
        ]
        settled_jobs = 0
        slashed_jobs = 0
        for idx, lap in enumerate(laptops):
            for w_idx, (iso, usage) in enumerate(workloads):
                job_id = f"job-l{idx+1:02d}-{w_idx+1}"
                ledger.lock_escrow(cap(controller, ctrl_grant, "economy.escrow:lock"), "client:nairobi-enterprise", job_id, 100)
                if idx >= fleet_size - 2 and w_idx == 2:
                    ledger.slash_and_refund(
                        cap(controller, ctrl_grant, "economy.escrow:slash"), job_id, lap.node_id, "timeout-sla-miss"
                    )
                    slashed_jobs += 1
                    continue
                claim = sign_work_receipt(
                    {"job_id": job_id, "worker_node_id": lap.node_id, "isolation": iso, "ok": True, **usage},
                    lap,
                )
                attested = attest_work_receipt(claim, attester_id)
                ledger.settle_receipt(cap(controller, ctrl_grant, "economy.receipt:settle"), attested)
                settled_jobs += 1

        payout_blocked = False
        try:
            ledger.approve_payout(cap(app_stranger, stranger_ro_grant, "economy.payout:approve"), l1.node_id, 10)
        except LedgerError as exc:
            payout_blocked = exc.code == "CapabilityDenied"
        _require(payout_blocked, "Unauthorized stranger payout was not blocked")

        payout_row = ledger.approve_payout(cap(human_leif, human_grant, "economy.payout:approve"), l1.node_id, 50, rail="mpesa-kes")

        ledger_reloaded = ComputeEconomyLedger(
            journal_path=ledger_journal,
            authorizer=auth,
            ledger_identity=ledger_id,
        )
        integrity = ledger_reloaded.verify_integrity()
        _require(integrity.get("ok") is True, f"Reloaded ledger integrity failed: {integrity}")

        total_laptop_earnings = sum(ledger_reloaded.balance_of(f"laptop:{lap.node_id}") for lap in laptops) + 50
        summary["simulated_fleet_onboarding"] = {
            "laptops_onboarded": len(laptops),
            "unique_ed25519_identities": len(unique_ids),
            "identity_reload_persistence_verified": True,
            "per_app_grants_minted": len(laptops) * 3,
            "cross_instance_3level_revocation_verified": True,
            "audit_chain_ok": audit_ok,
            "audit_chain_rows": audit_rows,
        }
        summary["economy_settlement"] = {
            "auth_mode": "real-ce-iam-ed25519+ce-pop-v1+replay-cache",
            "receipt_auth": "dual-ed25519-worker+independent-host-attester",
            "signed_journal_checkpoint": True,
            "jobs_settled": settled_jobs,
            "jobs_slashed_and_refunded": slashed_jobs,
            "total_laptop_credits_earned": total_laptop_earnings,
            "commons_stewardship_credits": ledger_reloaded.balance_of("commons:stewardship"),
            "sample_human_payout": payout_row["meta"],
            "unauthorized_payout_refused": payout_blocked,
            "journal_restart_reload_verified": True,
            "integrity": integrity,
        }

    summary["elapsed_s"] = round(time.monotonic() - t0, 2)
    # Never emit all_green=True when preflash was skipped!
    summary["all_green"] = not skip_preflash
    return summary


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(description="50-Laptop Defab Fleet Verification Harness")
    parser.add_argument("--fleet-size", type=int, default=50)
    parser.add_argument("--release-dir", type=Path, default=None)
    parser.add_argument("--manifest", type=Path, default=None)
    parser.add_argument("--vmlinuz", type=Path, default=None)
    parser.add_argument("--initrd", type=Path, default=None)
    parser.add_argument("--skip-preflash", action="store_true")
    args = parser.parse_args(argv)
    res = run_fleet_verification(
        fleet_size=args.fleet_size,
        release_dir=args.release_dir,
        manifest_path=args.manifest,
        vmlinuz_path=args.vmlinuz,
        initrd_path=args.initrd,
        skip_preflash=args.skip_preflash,
    )
    print(json.dumps(res, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
