"""End-to-end wiring tests for POSIX sh install-defab-stack.sh and OS/laptop script integration (w16)."""

from __future__ import annotations

import json
from pathlib import Path
import subprocess
import tempfile
import unittest
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parent.parent
NO_PROXY = urllib.request.build_opener(urllib.request.ProxyHandler({}))


class TestDefabWiring(unittest.TestCase):
    def test_shell_scripts_syntax_valid_and_posix_sh_compliant(self) -> None:
        posix_scripts = [
            ROOT / "usb-deploy/install-defab-stack.sh",
            ROOT / "installer/ce-install.sh",
        ]
        for sc in posix_scripts:
            self.assertTrue(sc.is_file(), f"Missing script {sc}")
            self.assertTrue(sc.read_text().startswith("#!/bin/sh"), f"{sc} must use POSIX #!/bin/sh")
            proc = subprocess.run(["/bin/sh", "-n", str(sc)], capture_output=True, text=True)
            self.assertEqual(proc.returncode, 0, f"POSIX sh -n failed for {sc}: {proc.stderr}")

        bash_scripts = [
            ROOT / "laptop/flash-raw-laptop.sh",
            ROOT / "iso/build-ce-os-iso.sh",
        ]
        for sc in bash_scripts:
            self.assertTrue(sc.is_file(), f"Missing script {sc}")
            proc = subprocess.run(["bash", "-n", str(sc)], capture_output=True, text=True)
            self.assertEqual(proc.returncode, 0, f"bash -n failed for {sc}: {proc.stderr}")

        # Verify ce-install.sh invokes install-defab-stack.sh through /bin/sh (Alpine BusyBox safe)
        ce_install_txt = (ROOT / "installer/ce-install.sh").read_text()
        self.assertIn("/bin/sh /opt/ce-os/usb-deploy/install-defab-stack.sh --root /mnt/ceos", ce_install_txt)

    def test_install_defab_stack_under_posix_sh_and_boot_economy_service(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            # Execute strictly via /bin/sh (dash on Debian, BusyBox ash on Alpine — NO bash!)
            proc = subprocess.run(
                ["/bin/sh", str(ROOT / "usb-deploy/install-defab-stack.sh"), "--root", str(root)],
                capture_output=True,
                text=True,
                check=True,
                env={"PATH": "/usr/bin:/bin"},
            )
            self.assertIn("DEFAB_STACK_INSTALLED", proc.stdout)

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

    def test_clean_git_checkout_iso_copy_block_does_not_abort(self) -> None:
        """Verify iso/build-ce-os-iso.sh step 3 succeeds on a clean git-tracked checkout."""
        with tempfile.TemporaryDirectory() as td:
            td_p = Path(td)
            clean_repo = td_p / "repo"
            rootfs = td_p / "rootfs"
            clean_repo.mkdir()
            rootfs.mkdir()
            # Export tracked HEAD + copy current working usb-deploy/app-mesh/economy-cell/iso
            arch = subprocess.Popen(["git", "-C", str(ROOT), "archive", "HEAD"], stdout=subprocess.PIPE)
            subprocess.run(["tar", "-C", str(clean_repo), "-xf", "-"], stdin=arch.stdout, check=True)
            assert arch.stdout is not None
            arch.stdout.close()
            arch.wait()
            # Overlay our updated POSIX install-defab-stack.sh & build-ce-os-iso.sh
            (clean_repo / "usb-deploy/install-defab-stack.sh").write_text(
                (ROOT / "usb-deploy/install-defab-stack.sh").read_text()
            )
            # Extract and run step 3 copy + install-defab-stack from build-ce-os-iso.sh
            iso_src = (ROOT / "iso/build-ce-os-iso.sh").read_text()
            start = iso_src.index("# 3. Copy ce-os application")
            end = iso_src.index('cp "$KERNEL_SRC"')
            snippet = f'set -euo pipefail\nROOT_DIR="{clean_repo}"\nWORK_DIR="{td_p}"\n' + iso_src[start:end]
            proc = subprocess.run(["bash", "-c", snippet], capture_output=True, text=True)
            self.assertEqual(proc.returncode, 0, f"Clean checkout ISO step 3 failed: {proc.stderr}")
            self.assertTrue((rootfs / "etc/systemd/user/ce-economy-ledger.service").is_file())
            self.assertIn("py3-cryptography", iso_src)

    def test_one_boot_verify_requires_initrd_when_declared_in_verified_or_empty_input(self) -> None:
        import hashlib, importlib.util
        spec = importlib.util.spec_from_file_location("obv", ROOT / "usb-deploy/one-boot-verify.py")
        assert spec and spec.loader
        obv = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(obv)
        with tempfile.TemporaryDirectory() as td:
            rd = Path(td)
            (rd / "layers").mkdir()
            inputs = {}
            for i in range(5):
                p = rd / "layers" / f"l{i}.squashfs"
                p.write_bytes(f"layer{i}".encode())
                inputs[f"layers/l{i}.squashfs"] = hashlib.sha256(p.read_bytes()).hexdigest()
            kern = rd / "vmlinuz"
            kern.write_bytes(b"KERNEL")
            inputs["vmlinuz"] = hashlib.sha256(kern.read_bytes()).hexdigest()
            # Case A: initrd.img declared in manifest["verified"] but missing on disk -> MUST fail closed!
            man = rd / "m1.json"
            man.write_text(json.dumps({"inputs": inputs, "verified": [f"checked initrd.img 123 {'a'*64}"]}))
            res_a = obv.verify_preflash(rd, man, vmlinuz_path=kern)
            self.assertFalse(res_a["safe_to_flash"], f"Missing verified initrd passed: {res_a}")
            # Case B: initrd.img declared as empty string in inputs -> MUST fail closed!
            man2 = rd / "m2.json"
            man2.write_text(json.dumps({"inputs": {**inputs, "initrd.img": ""}}))
            res_b = obv.verify_preflash(rd, man2, vmlinuz_path=kern)
            self.assertFalse(res_b["safe_to_flash"], f"Empty initrd digest passed: {res_b}")
            # Case C: malformed/uppercase `checked initrd.img` in manifest["verified"] -> MUST fail closed!
            for bad_line in (
                f"checked initrd.img 123 {'A'*64}",
                "checked initrd.img 123 not-a-hex-hash",
                "checked initrd.img badsize " + "a" * 64,
            ):
                man3 = rd / "m3.json"
                man3.write_text(json.dumps({"inputs": inputs, "verified": [bad_line]}))
                res_c = obv.verify_preflash(rd, man3, vmlinuz_path=kern)
                self.assertFalse(res_c["safe_to_flash"], f"Malformed verified line passed: {bad_line} -> {res_c}")


if __name__ == "__main__":
    unittest.main()
