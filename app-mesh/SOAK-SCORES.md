# [neon] Defab App-Mesh, Isolation & `.cell` Economy Soak Scores

| Timestamp (UTC) | Run ID | Mesh (20) | CapMesh (20) | Isolation (20) | Economy (25) | Preflash (15) | Total (100) | Elapsed (s) | Notes |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 2026-12-16 04:36:26Z | `run-6d9d5fc491` | 20.0 | 20.0 | 20.0 | 25.0 | 15.0 (`synthetic-self-test`, pre-cap) | **100.0** | 56.92 | Historical pre-cap run (synthetic preflash self-test; subsequent runs cap synthetic preflash at 12.0/15.0) |
| 2026-12-16 05:06:54Z | `run-069b3e52ef` | 17.5 | 20.0 | 20.0 | 25.0 | 12.0 (`synthetic-self-test`) | **94.5** | 39.98 | ce_net_mesh_probes:cap.ledger.Verify |
| 2026-12-16 05:07:36Z | `run-069b3e52ef` | 20.0 | 20.0 | 20.0 | 25.0 | 12.0 (`synthetic-self-test`) | **97.0** | 41.95 | All live mesh/cap/isolation/economy checks passed; preflash ran in synthetic-self-test mode (capped 12/15; pass DEFAB_RELEASE_DIR+DEFAB_MANIFEST for 15/15) |
