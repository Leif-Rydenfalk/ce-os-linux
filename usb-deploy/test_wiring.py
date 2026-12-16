"""End-to-end wiring tests for usb-deploy/install-defab-stack.sh and OS/laptop script integration."""

from __future__ import annotations

import json
from pathlib import Path
import subprocess
import tempfile
import time
import unittest
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parent.parent
NO_PROXY = urllib.request.build_opener(urllib.request.ProxyHandler({}))


class TestDefabWiring(unittest.TestCase):
    def test_shell_scripts_syntax_valid(self) -> None:
        scripts = [
            ROOT / "usb-deploy/install-defab-stack.sh",
            ROOT / "laptop/flash-raw-laptop.sh",
            ROOT / "iso/build-ce-os-iso.sh",
            ROOT / "installer/ce-install.sh",
        ]
        for sc in scripts:
            self.assertTrue(sc.is_file(), f"Missing script {sc}")
            cmd = ["sh", "-n", str(sc)] if sc.name == "ce-install.sh" else ["bash", "-n", str(sc)]
            proc = subprocess.run(cmd, capture_output=True, text=True)
            self.assertEqual(proc.returncode, 0, f"Syntax check failed for {sc}: {proc.stderr}")

    def test_install_defab_stack_into_staged_rootfs_and_boot_economy_service(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            proc = subprocess.run(
                ["bash", str(ROOT / "usb-deploy/install-defab-stack.sh"), "--root", str(root)],
                capture_output=True,
                text=True,
                check=True,
            )
            self.assertIn("DEFAB_STACK_INSTALLED", proc.stdout)

            # Verify systemd drop-ins & economy service unit exist in staged rootfs
            ordering = root / "etc/systemd/user/defab-inference.service.d/ordering.conf"
            xfce = root / "etc/systemd/user/xfconfd.service.d/xdg-env.conf"
            econ_unit = root / "etc/systemd/user/ce-economy-ledger.service"
            wants = root / "etc/systemd/user/default.target.wants/ce-economy-ledger.service"
            for p in (ordering, xfce, econ_unit):
                self.assertTrue(p.is_file(), f"Missing staged unit file: {p}")
            self.assertTrue(wants.is_symlink())
            self.assertIn("After=ce-node.service ce-door.service", ordering.read_text())
            self.assertIn("XDG_CONFIG_DIRS=/etc/xdg", xfce.read_text())
            self.assertIn("/opt/ce-os/economy-cell/server.py", econ_unit.read_text())

            # Verify installed economy server actually starts from staged /opt/ce-os and fails closed!
            staged_srv = root / "opt/ce-os/economy-cell/server.py"
            self.assertTrue(staged_srv.is_file())
            svc_proc = subprocess.Popen(
                [
                    "python3", "-u", str(staged_srv),
                    "--data-dir", str(root / "var/lib/defab-economy"),
                    "--host", "127.0.0.1",
                    "--port", "0",
                    "--offline-local-revocation",
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            try:
                assert svc_proc.stdout is not None
                line = svc_proc.stdout.readline().strip()
                info = json.loads(line)
                url = info["url"]

                with NO_PROXY.open(f"{url}/health", timeout=5) as r:
                    self.assertEqual(r.status, 200)
                    body = json.loads(r.read())
                    self.assertTrue(body["ok"])
                    self.assertEqual(body["api"], "economy.ledger")

                # Unauthenticated mint MUST fail closed with 403
                req = urllib.request.Request(
                    f"{url}/ops/mint",
                    data=json.dumps({"account": "attacker", "amount": 999}).encode(),
                    headers={"Content-Type": "application/json"},
                    method="POST",
                )
                with self.assertRaises(urllib.error.HTTPError) as ctx:
                    NO_PROXY.open(req, timeout=5)
                self.assertEqual(ctx.exception.code, 403)
            finally:
                svc_proc.terminate()
                svc_proc.wait(timeout=5)
                if svc_proc.stdout:
                    svc_proc.stdout.close()
                if svc_proc.stderr:
                    svc_proc.stderr.close()


if __name__ == "__main__":
    unittest.main()
