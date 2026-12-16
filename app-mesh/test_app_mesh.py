"""Integration tests for App-Level CE-Net Capability Mesh & Isolated Stranger-App Runner.

Exercises REAL `ce-iam` Ed25519 grants/attenuation/bound-PoP/revocation, REAL live `box.run`
CES-4 policy enforcement, and REAL live `compute.job` (`bwrap+scope`) escape containment.
"""

from __future__ import annotations

from pathlib import Path
import tempfile
import unittest

from app_cap_mesh import AppIdentity, AppMeshBroker
from stranger_runner import (
    build_ces4_wasm,
    probe_live_box_run_policy,
    run_live_bwrap_adversarial_suite,
)


class TestAppCapabilityMeshAndIsolation(unittest.TestCase):
    def test_per_app_capability_isolation_attenuation_pop_and_revocation(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            controller = AppIdentity("defab-controller", root / "controller")
            laptop_01 = AppIdentity("laptop-01", root / "laptop-01")
            laptop_02 = AppIdentity("laptop-02", root / "laptop-02")
            app_llm = AppIdentity("app-defab-llm", root / "app-llm")
            app_stranger = AppIdentity("app-stranger-wasm", root / "app-stranger")
            app_sub = AppIdentity("app-sub-worker", root / "app-sub")

            broker = AppMeshBroker(controller)

            # 1. Mint per-app grants on laptop-01 (Tailscale for INDIVIDUAL APPS, not devices)
            llm_grant = broker.issue_profile_grant("defab.llm", app_llm, laptop_01)
            stranger_grant = broker.issue_profile_grant("stranger.wasm", app_stranger, laptop_01)

            # 2. Authorized call with bound PoP succeeds!
            ok = broker.authorize_call(laptop_01, app_llm, llm_grant, "defab.llm:infer", b'{"prompt":"hi"}')
            self.assertTrue(ok["allowed"], f"Expected allowed, got {ok}")

            # 3. Cross-app privilege escalation FAILS CLOSED:
            #    app_llm cannot call box.run:start or compute.job:run!
            denied_action = broker.authorize_call(laptop_01, app_llm, llm_grant, "compute.job:run")
            self.assertFalse(denied_action["allowed"])

            # 4. Cross-device replay FAILS CLOSED:
            #    laptop-01 grant CANNOT be used on laptop-02!
            denied_node = broker.authorize_call(laptop_02, app_llm, llm_grant, "defab.llm:infer")
            self.assertFalse(denied_node["allowed"])

            # 5. Stolen bearer token FAILS CLOSED (wrong requester + bound PoP):
            #    app_stranger presenting app_llm's token is denied!
            stolen = broker.authorize_call(laptop_01, app_stranger, llm_grant, "defab.llm:infer")
            self.assertFalse(stolen["allowed"])

            # 6. Attenuation: app_stranger sub-delegates ONLY box.run:call to app_sub
            sub_grant = broker.attenuate_grant(
                holder=app_stranger,
                parent_grant=stranger_grant,
                sub_app=app_sub,
                narrowed_actions=["box.run:call"],
                expires_in=300,
                max_credits=50,
            )
            sub_ok = broker.authorize_call(laptop_01, app_sub, sub_grant, "box.run:call")
            self.assertTrue(sub_ok["allowed"], f"Attenuated call should succeed: {sub_ok}")
            sub_denied_widen = broker.authorize_call(laptop_01, app_sub, sub_grant, "box.run:start")
            self.assertFalse(sub_denied_widen["allowed"])

            # 7. Revoking parent nonce immediately kills both parent AND attenuated child!
            broker.revoke(stranger_grant["nonce"], reason="compromised-stranger-app")
            revoked_parent = broker.authorize_call(laptop_01, app_stranger, stranger_grant, "box.run:call")
            revoked_child = broker.authorize_call(laptop_01, app_sub, sub_grant, "box.run:call")
            self.assertFalse(revoked_parent["allowed"])
            self.assertFalse(revoked_child["allowed"])

            # 8. Hash-chained audit log verifies intact
            chain_ok, count = broker.verify_audit_chain()
            self.assertTrue(chain_ok)
            self.assertGreaterEqual(count, 10)

    def test_live_box_run_ces4_and_bwrap_scope_isolation(self) -> None:
        # Verify valid WASM magic header on all generated images
        for mode in ("good", "spin", "mem_bomb"):
            wasm = build_ces4_wasm(b'{"sum":42,"who":"ok"}', mode=mode)
            self.assertEqual(wasm[:8], b"\x00asm\x01\x00\x00\x00")

        # Verify live box.run + box.policy fail-closed enforcement on foreman-ops-1
        box_res = probe_live_box_run_policy(on="127.0.0.1")
        self.assertIsNotNone(box_res["put_image_digest"])
        self.assertTrue(box_res["fail_closed_verified"], f"box.run fail-closed check failed: {box_res}")
        self.assertTrue(box_res["native_elf_refused"], f"native ELF must be refused: {box_res}")

        # Verify live compute.job bwrap+scope containment against adversarial probes
        bwrap_res = run_live_bwrap_adversarial_suite(on="127.0.0.1")
        self.assertTrue(bwrap_res["all_passed"], f"bwrap+scope adversarial suite failed: {bwrap_res}")


if __name__ == "__main__":
    unittest.main()
