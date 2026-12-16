"""Adversarial & integration tests for App-Level CE-Net Capability Mesh & Isolated Stranger-App Runner (w8)."""

from __future__ import annotations

from pathlib import Path
import tempfile
import unittest

from app_cap_mesh import AppIdentity, AppMeshBroker, parse_verify_json
from stranger_runner import (
    probe_live_box_run_policy,
    run_live_bwrap_adversarial_suite,
    verify_ces4_wasm_runtime,
)


class TestAppCapabilityMeshAndIsolationHardened(unittest.TestCase):
    def test_parse_verify_json_fails_closed_on_authorized_false_or_missing(self) -> None:
        self.assertEqual(parse_verify_json(0, '{"authorized": true}')[0], True)
        self.assertEqual(parse_verify_json(0, '{"authorized": false}')[0], False)
        self.assertEqual(parse_verify_json(0, '{}')[0], False)
        self.assertEqual(parse_verify_json(0, '{"ok": true, "allowed": true}')[0], False)
        self.assertEqual(parse_verify_json(0, '')[0], False)
        self.assertEqual(parse_verify_json(1, '{"authorized": true}')[0], False)

    def test_three_level_attenuation_revocation_stripped_dict_and_restart_persistence(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            controller = AppIdentity("defab-controller", root / "controller")
            laptop_01 = AppIdentity("laptop-01", root / "laptop-01")
            laptop_02 = AppIdentity("laptop-02", root / "laptop-02")
            app_llm = AppIdentity("app-defab-llm", root / "app-llm")
            app_l1 = AppIdentity("app-stranger-l1", root / "app-l1")
            app_l2 = AppIdentity("app-stranger-l2", root / "app-l2")
            app_l3 = AppIdentity("app-stranger-l3", root / "app-l3")

            state_dir = root / "broker-state"
            broker = AppMeshBroker(controller, state_dir=state_dir, allow_offline_local_revocation=True)

            # 1. Mint per-app grants on laptop-01
            llm_grant = broker.issue_profile_grant("defab.llm", app_llm, laptop_01)
            g1 = broker.issue_profile_grant("stranger.wasm", app_l1, laptop_01)

            # 2. Valid bound PoP succeeds; cross-app, cross-laptop, stolen bearer token ALL fail closed
            self.assertTrue(broker.authorize_call(laptop_01, app_llm, llm_grant, "defab.llm:infer", b'{"p":"hi"}')["allowed"])
            self.assertFalse(broker.authorize_call(laptop_01, app_llm, llm_grant, "compute.job:run")["allowed"])
            self.assertFalse(broker.authorize_call(laptop_02, app_llm, llm_grant, "defab.llm:infer")["allowed"])
            self.assertFalse(broker.authorize_call(laptop_01, app_l1, llm_grant, "defab.llm:infer")["allowed"])

            # 3. 3-level attenuation: laptop_01 -> app_l1 (g1) -> app_l2 (g2) -> app_l3 (g3)
            g2 = broker.attenuate_grant(app_l1, g1, app_l2, ["box.run:call", "box.meter:read"], expires_in=600, max_credits=100)
            g3 = broker.attenuate_grant(app_l2, g2, app_l3, ["box.run:call"], expires_in=300, max_credits=50)

            res_g3 = broker.authorize_call(laptop_01, app_l3, g3["token"], "box.run:call")
            self.assertTrue(res_g3["allowed"], f"3-level attenuated token should succeed before revocation: {res_g3}")
            self.assertEqual(res_g3["chain_depth"], 3)

            # Cannot widen back to box.meter:read at level 3!
            self.assertFalse(broker.authorize_call(laptop_01, app_l3, g3["token"], "box.meter:read")["allowed"])

            # 4. Revoke root g1 -> MUST kill g1, g2, AND g3 EVEN WITH STRIPPED DICT / RAW TOKEN!
            broker.revoke_grant(g1["token"], reason="compromised-root-app")
            self.assertFalse(broker.authorize_call(laptop_01, app_l1, {"token": g1["token"]}, "box.run:call")["allowed"])
            self.assertFalse(broker.authorize_call(laptop_01, app_l2, {"token": g2["token"]}, "box.run:call")["allowed"])
            rev_g3 = broker.authorize_call(laptop_01, app_l3, {"token": g3["token"]}, "box.run:call")
            self.assertFalse(rev_g3["allowed"], "Exploit: stripped dict bypassed 3-level revocation!")
            self.assertIn("revoked_ancestor", rev_g3.get("reason", ""))

            before_ok, before_rows = broker.verify_audit_chain()
            self.assertTrue(before_ok)

            # 5. Restart persistence: reload AppMeshBroker from disk -> revocation & audit chain survive!
            broker2 = AppMeshBroker(controller, state_dir=state_dir, allow_offline_local_revocation=True)
            rev_after_restart = broker2.authorize_call(laptop_01, app_l3, g3["token"], "box.run:call")
            self.assertFalse(rev_after_restart["allowed"])
            after_ok, after_rows = broker2.verify_audit_chain()
            self.assertTrue(after_ok)
            self.assertEqual(after_rows, before_rows + 1)

    def test_cross_instance_broker_revocation_merge_and_linear_audit_chain(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            ctrl = AppIdentity("ctrl", root / "ctrl")
            lap = AppIdentity("lap", root / "lap")
            a1 = AppIdentity("a1", root / "a1")
            a2 = AppIdentity("a2", root / "a2")
            a3 = AppIdentity("a3", root / "a3")
            sd = root / "shared-state"

            srv = AppMeshBroker(ctrl, state_dir=sd, allow_offline_local_revocation=True)
            op = AppMeshBroker(ctrl, state_dir=sd, allow_offline_local_revocation=True)
            g1 = srv.issue_profile_grant("stranger.wasm", a1, lap)
            g2 = srv.attenuate_grant(a1, g1, a2, ["box.run:call"], expires_in=600)
            g3 = srv.attenuate_grant(a2, g2, a3, ["box.run:call"], expires_in=300)
            self.assertTrue(srv.authorize_call(lap, a3, g3["token"], "box.run:call")["allowed"])

            # Separate operator broker revokes g1 -> running srv MUST immediately reject g3!
            op.revoke_grant(g1["token"], reason="op-revoke-g1")
            self.assertFalse(srv.authorize_call(lap, a3, g3["token"], "box.run:call")["allowed"])

            # Running srv revokes unrelated gx -> MUST preserve g1 revocation (no lost update)!
            gx = srv.issue_profile_grant("defab.llm", a1, lap)
            srv.revoke_grant(gx["token"], reason="srv-revoke-gx")
            self.assertEqual(len(srv.current_revocations()), 2)
            self.assertFalse(srv.authorize_call(lap, a3, g3["token"], "box.run:call")["allowed"])

            # Fresh broker reloads unbroken linear audit.jsonl with zero fork errors!
            fresh = AppMeshBroker(ctrl, state_dir=sd, allow_offline_local_revocation=True)
            ok, rows = fresh.verify_audit_chain()
            self.assertTrue(ok)
            self.assertGreaterEqual(rows, 5)
            self.assertFalse(fresh.authorize_call(lap, a3, g3["token"], "box.run:call")["allowed"])

    def test_honest_live_box_run_policy_real_v8_wasm_execution_and_live_bwrap_suite(self) -> None:
        # 1. Real V8 WebAssembly execution of CES-4 good, off-contract, forbidden-import, mem-capped & native ELF
        wasm_res = verify_ces4_wasm_runtime()
        self.assertTrue(wasm_res["all_passed"], f"Real V8 WebAssembly verification failed: {wasm_res}")

        # 2. Honest live box.run probe (does not conflate PolicyRefused with NoIsolationClass)
        box_res = probe_live_box_run_policy(on="127.0.0.1")
        self.assertIsNotNone(box_res["put_image_digest"])
        self.assertTrue(box_res["live_box_run_policy_gate_enforced"], f"Live box.run policy gate check failed: {box_res}")
        if not (box_res.get("policy") or {}).get("strangers"):
            self.assertFalse(box_res["wasm_executed_on_live_box_run"])
            self.assertEqual(box_res["native_elf_rejection_stage"], "policy_gate_pre_load")
            self.assertFalse(box_res["native_elf_no_isolation_class_tested"])

        # 3. Live compute.job bwrap+scope 5-probe adversarial escape suite
        bwrap_res = run_live_bwrap_adversarial_suite(on="127.0.0.1")
        self.assertTrue(bwrap_res["all_passed"], f"bwrap+scope adversarial suite failed: {bwrap_res}")


if __name__ == "__main__":
    unittest.main()
