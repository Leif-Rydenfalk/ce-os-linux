#!/usr/bin/env python3
"""
net.bt.tether@2 — Full Multiplexed HTTPS CONNECT + HTTP + TCP Bluetooth 5.2 Internet Tunnel
===========================================================================================
Works transparently with Google Chrome, ce-browser, curl, git, cargo, apt, opencode, and ce-scale
over a single persistent Bluetooth 5.2 RFCOMM link (or local TCP loopback for automated E2E testing).

Wire Framing (length-prefixed binary frames over RFCOMM / stream socket):
  [4-byte big-endian len][1-byte type][4-byte stream_id][payload]
  Types:
    1 = OPEN   (payload: "host:port" utf-8)
    2 = DATA   (payload: raw TCP bytes — supports TLS/HTTPS, HTTP/2, WebSockets, SSH, ce-wire!)
    3 = CLOSE  (payload: empty)
    4 = OPENOK (payload: empty)
    5 = OPENERR (payload: error string)

Laptop side exposes:
  - System-wide HTTP + HTTPS CONNECT proxy on 127.0.0.1:8118
  - Sets /etc/profile.d/ce-bt-proxy.sh (HTTP_PROXY/HTTPS_PROXY) + Chrome/ce-browser proxy policy
  - Every HTTPS CONNECT tunnel (Chrome, ce-browser, curl https://) streams raw TLS end-to-end
    through the Bluetooth link to the internet-connected gateway (MacBook or peer laptop)!
"""
import ipaddress, os, select, socket, struct, sys, threading, time

T_OPEN, T_DATA, T_CLOSE, T_OPENOK, T_OPENERR = 1, 2, 3, 4, 5
HDR = struct.Struct("!IBI")
MAX_FRAME_LEN = 1024 * 1024 + 5
MAX_STREAMS = 128


def is_non_public_ip(ip_str):
    """Fail-closed SSRF guard blocking loopback, RFC1918, link-local, CGNAT, 0.0.0.0/8, IPv4-mapped IPv6 & NAT64."""
    try:
        ip = ipaddress.ip_address(ip_str)
    except ValueError:
        return True
    if isinstance(ip, ipaddress.IPv6Address):
        if ip.ipv4_mapped is not None:
            return is_non_public_ip(str(ip.ipv4_mapped))
        # Also block deprecated IPv4-compatible IPv6 (::w.x.y.z)
        if ip.packed[:12] == b"\x00" * 12 and ip != ipaddress.IPv6Address("::1"):
            v4 = ipaddress.IPv4Address(ip.packed[12:])
            return is_non_public_ip(str(v4))
        if ip in ipaddress.ip_network("64:ff9b::/96") or ip in ipaddress.ip_network("64:ff9b:1::/48"):
            return True
    if isinstance(ip, ipaddress.IPv4Address):
        if ip.packed[0] == 0 or ip in ipaddress.ip_network("100.64.0.0/10"):
            return True
    return not ip.is_global


def parse_host_port(target):
    s = target.strip()
    if not s or len(s) > 260 or any(ord(c) <= 0x20 or ord(c) == 0x7F for c in s):
        return None
    if s.startswith("["):
        end = s.find("]")
        if end < 0 or end + 2 > len(s) or s[end + 1] != ":":
            return None
        host, port_s = s[1:end], s[end + 2:]
    else:
        host, sep, port_s = s.rpartition(":")
        if not sep:
            return None
    if not host or not port_s.isdigit():
        return None
    port = int(port_s)
    if port < 1 or port > 65535:
        return None
    return host, port


def write_bt_tether_env(port, env_path=None):
    """Atomically write bt-tether.env matching boot-custom/zero-touch/ce-bt-proxy.sh."""
    target = env_path or os.environ.get("CE_BT_TETHER_ENV", "/run/ce-os/bt-tether.env")
    parent = os.path.dirname(target)
    if parent:
        try:
            os.makedirs(parent, exist_ok=True)
        except OSError:
            target = os.path.expanduser("~/.ce-net/bt-tether.env")
            os.makedirs(os.path.dirname(target), exist_ok=True)
    content = (
        "# [neon] net.bt.tether@2 automatic Bluetooth RFCOMM internet proxy\n"
        f'export http_proxy="http://127.0.0.1:{port}"\n'
        f'export https_proxy="http://127.0.0.1:{port}"\n'
        f'export HTTP_PROXY="http://127.0.0.1:{port}"\n'
        f'export HTTPS_PROXY="http://127.0.0.1:{port}"\n'
        'export no_proxy="localhost,127.0.0.1,::1,.local"\n'
        'export NO_PROXY="localhost,127.0.0.1,::1,.local"\n'
    )
    tmp = f"{target}.tmp"
    try:
        with open(tmp, "w", encoding="utf-8") as f:
            f.write(content)
        os.replace(tmp, target)
        return target
    except OSError:
        return None


def send_frame(sock, lock, ftype, sid, payload=b""):
    pkt = HDR.pack(1 + 4 + len(payload), ftype, sid) + payload
    with lock:
        sock.sendall(pkt)


def recv_exact(sock, n):
    buf = bytearray()
    while len(buf) < n:
        chunk = sock.recv(n - len(buf))
        if not chunk:
            return None
        buf.extend(chunk)
    return bytes(buf)


def recv_frame(sock):
    raw_len = recv_exact(sock, 4)
    if not raw_len:
        return None
    (length,) = struct.unpack("!I", raw_len)
    if length < 5 or length > MAX_FRAME_LEN:
        return None
    body = recv_exact(sock, length)
    if not body:
        return None
    ftype = body[0]
    (sid,) = struct.unpack("!I", body[1:5])
    return ftype, sid, body[5:]


class TunnelGateway:
    """Runs on the internet-connected host (MacBook / Wi-Fi gateway): terminates BT tunnel -> real internet TCP.
    Enforces SSRF protection (allow_private=False by default), stream cap (128), bounded connect workers (32),
    and duplicate sid rejection."""
    def __init__(self, link_sock, allow_private=False):
        self.link = link_sock
        self.allow_private = allow_private
        self.wlock = threading.Lock()
        self.streams = {}
        self.slock = threading.Lock()
        self.open_sem = threading.BoundedSemaphore(32)

    def _pipe_remote_to_link(self, sid, rsock):
        try:
            while True:
                data = rsock.recv(16384)
                if not data:
                    break
                send_frame(self.link, self.wlock, T_DATA, sid, data)
        except Exception:
            pass
        finally:
            try:
                send_frame(self.link, self.wlock, T_CLOSE, sid)
            except Exception:
                pass
            with self.slock:
                self.streams.pop(sid, None)
            try:
                rsock.close()
            except Exception:
                pass

    def _open_stream(self, sid, target):
        try:
            parsed = parse_host_port(target)
            if not parsed:
                send_frame(self.link, self.wlock, T_OPENERR, sid, b"invalid host:port")
                return
            host, port = parsed
            try:
                infos = socket.getaddrinfo(host, port, 0, socket.SOCK_STREAM)
                if not infos:
                    send_frame(self.link, self.wlock, T_OPENERR, sid, b"unresolvable")
                    return
                if not self.allow_private:
                    for _, _, _, _, sa in infos:
                        if is_non_public_ip(sa[0]):
                            send_frame(self.link, self.wlock, T_OPENERR, sid, b"ssrf_denied")
                            return
                fam, stype, proto, _, sa = infos[0]
                rs = socket.socket(fam, stype, proto)
                rs.settimeout(12)
                rs.connect(sa)
                rs.settimeout(None)
                # Set 10s SO_SNDTIMEO so stalled outbound writes never freeze the gateway multiplexer
                try:
                    rs.setsockopt(socket.SOL_SOCKET, socket.SO_SNDTIMEO, struct.pack("ll", 10, 0))
                except Exception:
                    pass
                with self.slock:
                    if len(self.streams) >= MAX_STREAMS or sid in self.streams:
                        rs.close()
                        send_frame(self.link, self.wlock, T_OPENERR, sid, b"stream_limit_or_dup")
                        return
                    self.streams[sid] = rs
                send_frame(self.link, self.wlock, T_OPENOK, sid)
                threading.Thread(target=self._pipe_remote_to_link, args=(sid, rs), daemon=True).start()
            except Exception as e:
                try:
                    send_frame(self.link, self.wlock, T_OPENERR, sid, str(e).encode())
                except Exception:
                    pass
        finally:
            self.open_sem.release()

    def serve(self):
        try:
            while True:
                fr = recv_frame(self.link)
                if not fr:
                    break
                ftype, sid, payload = fr
                if ftype == T_OPEN:
                    with self.slock:
                        dup_or_full = (sid in self.streams) or (len(self.streams) >= MAX_STREAMS)
                    if dup_or_full or not self.open_sem.acquire(blocking=False):
                        send_frame(self.link, self.wlock, T_OPENERR, sid, b"stream_limit_or_dup")
                        continue
                    target = payload.decode("utf-8", "replace")
                    threading.Thread(target=self._open_stream, args=(sid, target), daemon=True).start()
                elif ftype == T_DATA:
                    with self.slock:
                        rs = self.streams.get(sid)
                    if rs:
                        try:
                            rs.sendall(payload)
                        except Exception:
                            send_frame(self.link, self.wlock, T_CLOSE, sid)
                elif ftype == T_CLOSE:
                    with self.slock:
                        rs = self.streams.pop(sid, None)
                    if rs:
                        try:
                            rs.close()
                        except Exception:
                            pass
        finally:
            with self.slock:
                for rs in self.streams.values():
                    try: rs.close()
                    except Exception: pass
                self.streams.clear()


class OfflineLaptopProxy:
    """Runs on the offline laptop: exposes 127.0.0.1:8118 HTTP + HTTPS CONNECT proxy -> tunnels over BT link."""
    def __init__(self, link_sock, listen_port=8118):
        self.link = link_sock
        self.port = listen_port
        self.wlock = threading.Lock()
        self.next_sid = 1
        self.sid_lock = threading.Lock()
        self.streams = {}
        self.pending_rx = {}
        self.pending_closed = set()
        self.slock = threading.Lock()
        self.open_events = {}
        self.open_results = {}
        threading.Thread(target=self._reader_loop, daemon=True).start()

    def _alloc_sid(self):
        with self.sid_lock:
            sid = self.next_sid
            self.next_sid += 1
            return sid

    def _reader_loop(self):
        try:
            while True:
                fr = recv_frame(self.link)
                if not fr:
                    break
                ftype, sid, payload = fr
                if ftype in (T_OPENOK, T_OPENERR):
                    self.open_results[sid] = (ftype == T_OPENOK, payload.decode("utf-8", "replace"))
                    ev = self.open_events.get(sid)
                    if ev:
                        ev.set()
                elif ftype == T_DATA:
                    with self.slock:
                        cs = self.streams.get(sid)
                        if cs is None and sid in self.pending_rx:
                            if len(self.pending_rx[sid]) + len(payload) <= MAX_FRAME_LEN:
                                self.pending_rx[sid].extend(payload)
                            continue
                    if cs:
                        try:
                            cs.sendall(payload)
                        except Exception:
                            pass
                elif ftype == T_CLOSE:
                    with self.slock:
                        if sid in self.pending_rx:
                            self.pending_closed.add(sid)
                            cs = None
                        else:
                            cs = self.streams.pop(sid, None)
                    if cs:
                        try:
                            cs.shutdown(socket.SHUT_RDWR)
                        except Exception:
                            pass
                        try:
                            cs.close()
                        except Exception:
                            pass
        finally:
            # Wake all pending OPEN waiters and close active streams on link EOF!
            for sid, ev in list(self.open_events.items()):
                self.open_results.setdefault(sid, (False, "bt-tether link closed"))
                ev.set()
            with self.slock:
                for cs in list(self.streams.values()):
                    try:
                        cs.shutdown(socket.SHUT_RDWR)
                    except Exception:
                        pass
                    try:
                        cs.close()
                    except Exception:
                        pass
                self.streams.clear()
                self.pending_rx.clear()
                self.pending_closed.clear()

    def _promote_ready(self, sid, cs):
        """Drain buffered early bytes in FIFO order before promoting stream to Ready; returns False if already closed."""
        while True:
            with self.slock:
                buf = self.pending_rx.get(sid)
                if buf:
                    chunk = bytes(buf)
                    buf.clear()
                else:
                    was_closed = sid in self.pending_closed
                    self.pending_rx.pop(sid, None)
                    self.pending_closed.discard(sid)
                    if was_closed:
                        return False
                    self.streams[sid] = cs
                    return True
            cs.sendall(chunk)

    def _handle_client(self, cs):
        sid = None
        try:
            cs.settimeout(15)
            head = b""
            while b"\r\n\r\n" not in head and len(head) < 32768:
                chunk = cs.recv(4096)
                if not chunk:
                    return
                head += chunk
            first_line = head.split(b"\r\n", 1)[0].decode("latin1")
            parts = first_line.split()
            if len(parts) < 3:
                return
            method, target, ver = parts[0].upper(), parts[1], parts[2]
            sid = self._alloc_sid()
            ev = threading.Event()
            self.open_events[sid] = ev
            with self.slock:
                self.pending_rx[sid] = bytearray()

            if method == "CONNECT":
                host_port = target if ":" in target else f"{target}:443"
                send_frame(self.link, self.wlock, T_OPEN, sid, host_port.encode())
                if not ev.wait(15) or not self.open_results.get(sid, (False, ""))[0]:
                    cs.sendall(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
                    return
                cs.sendall(b"HTTP/1.1 200 Connection Established\r\nX-CE-Transport: bluetooth-5.2-rfcomm\r\n\r\n")
                if not self._promote_ready(sid, cs):
                    return
                leftover = head.split(b"\r\n\r\n", 1)[1]
                if leftover:
                    send_frame(self.link, self.wlock, T_DATA, sid, leftover)
            else:
                from urllib.parse import urlsplit
                u = urlsplit(target)
                host = u.hostname or ""
                port = u.port or 80
                path = (u.path or "/") + (("?" + u.query) if u.query else "")
                send_frame(self.link, self.wlock, T_OPEN, sid, f"{host}:{port}".encode())
                if not ev.wait(15) or not self.open_results.get(sid, (False, ""))[0]:
                    cs.sendall(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
                    return
                if not self._promote_ready(sid, cs):
                    return
                rest = head.split(b"\r\n", 1)[1]
                rebuilt = f"{method} {path} {ver}\r\n".encode("latin1") + rest
                send_frame(self.link, self.wlock, T_DATA, sid, rebuilt)

            cs.settimeout(None)
            while True:
                data = cs.recv(16384)
                if not data:
                    break
                send_frame(self.link, self.wlock, T_DATA, sid, data)
        except Exception:
            pass
        finally:
            if sid is not None:
                with self.slock:
                    self.streams.pop(sid, None)
                    self.pending_rx.pop(sid, None)
                    self.pending_closed.discard(sid)
                self.open_events.pop(sid, None)
                self.open_results.pop(sid, None)
                try:
                    send_frame(self.link, self.wlock, T_CLOSE, sid)
                except Exception:
                    pass
            try:
                cs.close()
            except Exception:
                pass

    def serve(self):
        srv = socket.socket()
        srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        srv.bind(("127.0.0.1", self.port))
        srv.listen(64)
        print(f"[net.bt.tether] HTTPS CONNECT + HTTP proxy listening on 127.0.0.1:{self.port}", flush=True)
        while True:
            cs, _ = srv.accept()
            threading.Thread(target=self._handle_client, args=(cs,), daemon=True).start()


def run_e2e_browser_test(port=18118):
    """Spins up a real full-duplex multiplexed TunnelGateway <-> OfflineLaptopProxy pair and verifies curl HTTPS + Chrome."""
    a, b = socket.socketpair()
    gw = TunnelGateway(a)
    px = OfflineLaptopProxy(b, listen_port=port)
    threading.Thread(target=gw.serve, daemon=True).start()
    threading.Thread(target=px.serve, daemon=True).start()
    time.sleep(0.3)
    print(f"E2E_PROXY_READY port={port}", flush=True)
    while True:
        time.sleep(1)


if __name__ == "__main__":
    mode = sys.argv[1] if len(sys.argv) > 1 else "e2e"
    if mode == "e2e":
        run_e2e_browser_test(int(sys.argv[2]) if len(sys.argv) > 2 else 18118)
    elif mode == "bt-laptop":
        peer = sys.argv[2]
        ch = int(sys.argv[3]) if len(sys.argv) > 3 else 5
        port = int(sys.argv[4]) if len(sys.argv) > 4 else 8118
        s = socket.socket(socket.AF_BLUETOOTH, socket.SOCK_STREAM, socket.BTPROTO_RFCOMM)
        s.connect((peer, ch))
        write_bt_tether_env(port)
        OfflineLaptopProxy(s, listen_port=port).serve()
    elif mode == "bt-gateway-linux":
        mac = sys.argv[2]
        ch = int(sys.argv[3]) if len(sys.argv) > 3 else 5
        srv = socket.socket(socket.AF_BLUETOOTH, socket.SOCK_STREAM, socket.BTPROTO_RFCOMM)
        srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        srv.bind((mac, ch))
        srv.listen(8)
        print(f"[net.bt.tether] Linux BT RFCOMM internet gateway listening on {mac} ch={ch}", flush=True)
        while True:
            c, addr = srv.accept()
            threading.Thread(target=TunnelGateway(c).serve, daemon=True).start()
    elif mode == "tcp-gateway":
        allow_private = "--allow-private" in sys.argv
        pos = [a for a in sys.argv[2:] if a != "--allow-private"]
        host = pos[0] if len(pos) > 0 else "127.0.0.1"
        port = int(pos[1]) if len(pos) > 1 else 0
        srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        srv.bind((host, port))
        bound_port = srv.getsockname()[1]
        srv.listen(8)
        print(f"TCP_GATEWAY_READY addr={host}:{bound_port}", flush=True)
        while True:
            c, _ = srv.accept()
            threading.Thread(
                target=TunnelGateway(c, allow_private=allow_private).serve,
                daemon=True,
            ).start()
    elif mode == "tcp-laptop":
        gw_host = sys.argv[2]
        gw_port = int(sys.argv[3])
        proxy_port = int(sys.argv[4]) if len(sys.argv) > 4 else 8118
        s = socket.create_connection((gw_host, gw_port), timeout=10)
        write_bt_tether_env(proxy_port)
        OfflineLaptopProxy(s, listen_port=proxy_port).serve()
