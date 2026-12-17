# `cloud.personal` (`ce://cloud/personal`) — Free Personal Cloud Container

Zero-fee, self-hosted Personal Cloud running right on your 2 `ce-os` laptops:
- Uses rootless `podman` / `docker` (`filebrowser/filebrowser` or `nextcloud` when `--engine container` is requested and image/runtime is available), OR launches the built-in zero-dependency Personal Cloud server (`cloud_server.py`) instantaneously on an ephemeral `:0` port with zero internet dependency!
- Stores files, photos, and Markdown notes in `~/PersonalCloud/`, syncs across sibling laptops via `ce-peer-sync` (`ce://sync/peer`), and announces `/run/ce-os/cell-registry/cloud.personal.cell.json` (`ce://cloud/personal`).
- Always opened via clean `ce://cloud/personal` through `net.uri.resolve` (never raw-IP `ce://web/` links).
