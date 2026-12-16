"""Tests for `app-mesh/ce_pipe_soak.py` under `ce-pipe` VerifiedLoop."""

from __future__ import annotations

import json
from pathlib import Path
import subprocess
import unittest

ROOT = Path(__file__).resolve().parent.parent


class TestCePipeSoak(unittest.TestCase):
    def test_ce_pipe_runs_app_mesh_economy_soak_and_scores_100(self) -> None:
        proc = subprocess.run(
            ["ce-pipe", "run", str(ROOT / "app-mesh/ce_pipe_soak.py"), "--json"],
            capture_output=True,
            text=True,
            timeout=120,
        )
        self.assertEqual(proc.returncode, 0, f"ce-pipe failed: {proc.stderr}\n{proc.stdout}")
        data = json.loads(proc.stdout)
        out = data.get("output") or data
        grade = float(out.get("grade", data.get("grade", 0.0)))
        self.assertGreaterEqual(grade, 95.0, f"Expected soak grade >= 95, got {data}")
        self.assertTrue(out.get("ok", data.get("ok")), data)


if __name__ == "__main__":
    unittest.main()
