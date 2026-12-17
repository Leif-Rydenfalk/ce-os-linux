# net.bt.tether@1 (`ce://net/bt-tether`)

Pure-Rust Bluetooth RFCOMM internet sharing & `ce-wire` / `ce-scale` traffic multiplexer.

- Real Linux kernel `AF_BLUETOOTH` (`31`) / `BTPROTO_RFCOMM` (`3`) socket implementation (`libc`), plus RFCOMM serial TTY (`/dev/rfcomm0` / macOS `/dev/cu.*`) and TCP bridge transport.
- Multiplexed binary framing protocol (`CEBT` v1) with IEEE CRC-32 verification per frame, concurrent full-duplex streams, and RTT keepalive (`PING`/`PONG`).
- **Gateway mode** (`ce-bt-tether gateway`): runs on an online Mac or peer laptop; accepts offline laptops over Bluetooth RFCOMM and routes HTTP, HTTPS, DNS, and `ce-wire` streams to the internet/mesh.
- **Client mode** (`ce-bt-tether client`): runs on an offline laptop; exposes local HTTP + HTTPS `CONNECT` proxy, RFC 1928 SOCKS5 proxy (remote DNS on gateway), and `ce-wire` TCP forwarder announced in `/run/ce-os/cell-registry/net.bt.tether.cell.json`.
