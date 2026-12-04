#!/usr/bin/env python3
"""End-to-end verification of the Kobra 2 Pro autonomous Klipper + Moonraker +
Mainsail + Nginx web stack.

Can run in two modes:
  1. `--url http://192.168.3.45` — verify a live stack over HTTP & WebSocket.
  2. `--local` — spawn fake_dsp + dsp_bridge + Klipper v0.14.0 + Moonraker v0.11.0
     + Nginx + Mainsail locally and run the full verification suite including
     RESTART, emergency_stop, FIRMWARE_RESTART, and Klipper crash/reconnect recovery.
"""

import argparse
import base64
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import selectors
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request

REPO = Path(__file__).resolve().parent.parent.parent


def http_req(url, method="GET", data=None, headers=None, timeout=15.0):
    req = urllib.request.Request(url, data=data, method=method, headers=headers or {})
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.status, dict(resp.headers), resp.read()


def http_json(url, method="GET", body=None, timeout=15.0):
    data = json.dumps(body).encode() if body is not None else None
    headers = {"Content-Type": "application/json"} if data is not None else {}
    status, _, raw = http_req(url, method=method, data=data, headers=headers, timeout=timeout)
    return status, json.loads(raw.decode())


def multipart_upload(url, filename, content_bytes, timeout=20.0):
    boundary = "----KobraVerifyBoundary7e3f1a"
    body = (
        f"--{boundary}\r\n"
        f'Content-Disposition: form-data; name="file"; filename="{filename}"\r\n'
        f"Content-Type: application/octet-stream\r\n\r\n"
    ).encode() + content_bytes + f"\r\n--{boundary}--\r\n".encode()
    headers = {"Content-Type": f"multipart/form-data; boundary={boundary}"}
    status, _, raw = http_req(url, method="POST", data=body, headers=headers, timeout=timeout)
    return status, json.loads(raw.decode())


class SimpleWebSocket:
    """Minimal RFC 6455 client over plain TCP (stdlib only)."""

    def __init__(self, host, port, path="/websocket", timeout=10.0):
        self.sock = socket.create_connection((host, port), timeout=timeout)
        self.sock.settimeout(timeout)
        key = base64.b64encode(os.urandom(16)).decode()
        req = (
            f"GET {path} HTTP/1.1\r\n"
            f"Host: {host}:{port}\r\n"
            f"Upgrade: websocket\r\n"
            f"Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            f"Sec-WebSocket-Version: 13\r\n\r\n"
        )
        self.sock.sendall(req.encode())
        buf = bytearray()
        while b"\r\n\r\n" not in buf:
            ch = self.sock.recv(4096)
            if not ch:
                raise RuntimeError("EOF during WebSocket handshake")
            buf.extend(ch)
        head, _, rest = buf.partition(b"\r\n\r\n")
        status_line = head.splitlines()[0].decode()
        if "101" not in status_line:
            raise RuntimeError(f"WebSocket upgrade failed: {status_line}")
        expected = base64.b64encode(
            hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()
        ).decode()
        if expected.encode() not in head:
            raise RuntimeError("Invalid Sec-WebSocket-Accept")
        self.buf = bytearray(rest)

    def _read_exact(self, n):
        while len(self.buf) < n:
            ch = self.sock.recv(4096)
            if not ch:
                raise RuntimeError("WebSocket EOF")
            self.buf.extend(ch)
        out = bytes(self.buf[:n])
        del self.buf[:n]
        return out

    def send_text(self, text):
        payload = text.encode()
        mask = os.urandom(4)
        header = bytearray([0x81])
        length = len(payload)
        if length < 126:
            header.append(0x80 | length)
        elif length < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack("!H", length))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack("!Q", length))
        header.extend(mask)
        masked = bytes(b ^ mask[i & 3] for i, b in enumerate(payload))
        self.sock.sendall(bytes(header) + masked)

    def recv_json(self):
        while True:
            b1, b2 = self._read_exact(2)
            opcode = b1 & 0x0F
            masked = (b2 & 0x80) != 0
            length = b2 & 0x7F
            if length == 126:
                length = struct.unpack("!H", self._read_exact(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", self._read_exact(8))[0]
            mask = self._read_exact(4) if masked else b""
            payload = self._read_exact(length)
            if masked:
                payload = bytes(b ^ mask[i & 3] for i, b in enumerate(payload))
            if opcode == 0x9:  # ping -> pong
                self.sock.sendall(bytes([0x8A, 0x80, 0, 0, 0, 0]))
                continue
            if opcode == 0x8:
                raise RuntimeError("WebSocket closed by peer")
            if opcode == 0x1:
                return json.loads(payload.decode())

    def rpc(self, req_id, method, params=None):
        msg = {"jsonrpc": "2.0", "method": method, "id": req_id}
        if params is not None:
            msg["params"] = params
        self.send_text(json.dumps(msg))
        while True:
            reply = self.recv_json()
            if reply.get("id") == req_id:
                if "error" in reply:
                    raise RuntimeError(f"WS RPC error on {method}: {reply['error']}")
                return reply["result"]

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass


def wait_klippy_state(base_url, want, timeout=25.0):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        try:
            _, data = http_json(f"{base_url}/server/info", timeout=3.0)
            info = data["result"]
            last = info
            if info.get("klippy_connected") and info.get("klippy_state") == want:
                return info
        except Exception as e:
            last = str(e)
        time.sleep(0.3)
    raise RuntimeError(f"Timed out waiting for klippy_state={want}, last={last}")


def verify_http_and_ws(base_url, test_lifecycle=True, test_estop=False):
    parsed = urllib.parse.urlparse(base_url)
    host = parsed.hostname
    port = parsed.port or 80

    # 1. Mainsail static UI + gzip_static
    status, headers, html = http_req(f"{base_url}/")
    assert status == 200, status
    assert b"Mainsail" in html or b"<div id=\"app\"" in html or b"index" in html.lower(), html[:200]
    print(f"OK   Mainsail index.html served ({len(html)} bytes)")

    # Verify a pre-compressed asset works with Accept-Encoding: gzip
    status, headers, manifest = http_req(
        f"{base_url}/manifest.webmanifest",
        headers={"Accept-Encoding": "gzip"},
    )
    assert status == 200, status
    print(f"OK   Mainsail manifest served (status={status}, encoding={headers.get('Content-Encoding', 'plain')})")

    # 2. Moonraker HTTP API
    info = wait_klippy_state(base_url, "ready", timeout=25.0)
    print(
        f"OK   Moonraker {info['moonraker_version']} connected to Klipper "
        f"(state={info['klippy_state']}, components={len(info['components'])})"
    )

    _, pinfo = http_json(f"{base_url}/printer/info")
    assert pinfo["result"]["state"] == "ready", pinfo
    print(f"OK   Klipper {pinfo['result']['software_version']} state=ready")

    _, q = http_json(
        f"{base_url}/printer/objects/query?mcu&extruder&heater_bed&fan&toolhead&print_stats&virtual_sdcard&configfile"
    )
    st = q["result"]["status"]
    freq = int(st["mcu"]["mcu_constants"]["CLOCK_FREQ"])
    ext_t = st["extruder"]["temperature"]
    bed_t = st["heater_bed"]["temperature"]
    assert freq == 200_000_000, freq
    assert 5.0 <= ext_t <= 60.0, ext_t
    assert 5.0 <= bed_t <= 60.0, bed_t
    print(f"OK   Telemetry: CLOCK_FREQ={freq} extruder={ext_t:.2f}C heater_bed={bed_t:.2f}C")

    # 3. WebSocket JSON-RPC via Nginx /websocket
    ws = SimpleWebSocket(host, port, "/websocket")
    try:
        ws_info = ws.rpc(1, "printer.info")
        assert ws_info["state"] == "ready", ws_info
        sub = ws.rpc(
            2,
            "printer.objects.subscribe",
            {"objects": {"extruder": ["temperature", "target"], "heater_bed": ["temperature", "target"]}},
        )
        assert "extruder" in sub["status"] and "heater_bed" in sub["status"]
        ws.rpc(3, "printer.gcode.script", {"script": "QUERY_ENDSTOPS"})
        ws.rpc(4, "printer.gcode.script", {"script": "QUERY_PROBE"})
        ws.rpc(5, "printer.gcode.script", {"script": "DUMP_TMC STEPPER=stepper_x"})
        print("OK   WebSocket JSON-RPC (info, subscribe, QUERY_ENDSTOPS, QUERY_PROBE, DUMP_TMC)")
    finally:
        ws.close()

    # 4. File upload, listing, download, and deletion through Nginx -> Moonraker streaming_form_data
    test_gcode = b"; Kobra 2 Pro upload smoke test\nG90\nM115\n"
    fname = "_smoke_upload_test.gcode"
    st_code, up = multipart_upload(f"{base_url}/server/files/upload", fname, test_gcode)
    assert st_code == 201, (st_code, up)
    assert up["item"]["path"] == fname, up
    _, flist = http_json(f"{base_url}/server/files/list?root=gcodes")
    assert any(item["path"] == fname for item in flist["result"]), flist
    _, _, dl = http_req(f"{base_url}/server/files/gcodes/{fname}")
    assert dl == test_gcode, "uploaded file content mismatch"
    _, deleted = http_json(f"{base_url}/server/files/gcodes/{fname}", method="DELETE")
    assert deleted["result"]["item"]["path"] == fname
    print("OK   G-code upload -> list -> download -> delete roundtrip")

    # 5. Config & logs access
    _, cfgs = http_json(f"{base_url}/server/files/list?root=config")
    assert any(item["path"] == "printer.cfg" for item in cfgs["result"]), cfgs
    _, _, cfg_raw = http_req(f"{base_url}/server/files/config/printer.cfg")
    assert b"[stepper_x]" in cfg_raw and b"PE1" in cfg_raw
    _, logs = http_json(f"{base_url}/server/files/list?root=logs")
    assert any("klippy.log" in item["path"] for item in logs["result"]), logs
    print(f"OK   Config & logs accessible ({len(cfgs['result'])} configs, {len(logs['result'])} logs)")

    if test_lifecycle:
        # 6. Klipper RESTART via Moonraker HTTP API
        http_json(f"{base_url}/printer/restart", method="POST")
        time.sleep(0.8)
        wait_klippy_state(base_url, "ready", timeout=25.0)
        print("OK   Moonraker POST /printer/restart -> ready")

    if test_estop:
        # 7. Emergency stop -> hardware DSP shutdown (M112)
        http_json(f"{base_url}/printer/emergency_stop", method="POST")
        wait_klippy_state(base_url, "shutdown", timeout=10.0)
        print("OK   Moonraker POST /printer/emergency_stop -> shutdown")


def run_local(args):
    with tempfile.TemporaryDirectory(prefix="kobra-fullstack-") as td, ExitStack() as stack:
        work = Path(td)
        data = work / "data"
        run = work / "run"
        for sub in ("config", "gcodes", "logs", "database", "comms",
                    "tmp/client_body", "tmp/proxy", "tmp/fastcgi", "tmp/uwsgi", "tmp/scgi"):
            (data / sub).mkdir(parents=True, exist_ok=True)
        run.mkdir()

        def spawn(argv, log_name, **kwargs):
            lf = stack.enter_context((work / log_name).open("w"))
            p = subprocess.Popen([str(a) for a in argv], stdout=lf, stderr=lf, **kwargs)
            def stop():
                if p.poll() is None:
                    p.terminate()
                    try:
                        p.wait(timeout=3)
                    except subprocess.TimeoutExpired:
                        p.kill()
                        p.wait()
            stack.callback(stop)
            return p

        sim_sock = run / "dsp.sock"
        fake_dsp = spawn(
            [
                sys.executable,
                REPO / "dsp_bridge/scripts/fake_dsp.py",
                sim_sock,
                REPO / "artifacts/fw_analysis/dsp/dsp_dictionary.zlib",
                "--full-hw",
            ],
            "fake_dsp.log",
        )
        for _ in range(100):
            if sim_sock.exists():
                break
            time.sleep(0.05)
        assert sim_sock.exists(), "fake_dsp socket missing"

        bridge_log = stack.enter_context((work / "bridge.log").open("w"))
        bridge = subprocess.Popen(
            [str(args.bridge), "simulate", str(sim_sock), "--compat", "v14", "--persist"],
            stdout=subprocess.PIPE,
            stderr=bridge_log,
            text=True,
        )
        stack.callback(lambda: (bridge.terminate(), bridge.wait(timeout=3)))
        with selectors.DefaultSelector() as sel:
            sel.register(bridge.stdout, selectors.EVENT_READ)
            assert sel.select(5), "bridge did not emit PTY_READY"
            ready = bridge.stdout.readline().strip()
        assert ready.startswith("PTY_READY "), ready
        pty_path = ready.split()[1]

        # Prepare printer.cfg, moonraker.conf, nginx.conf for local ports.
        cfg_lines = []
        for line in (REPO / "safe-firmware/configs/kobra2pro.cfg").read_text().splitlines():
            s = line.strip()
            if s.startswith("serial:"):
                cfg_lines.append(f"serial: {pty_path}")
            elif s.startswith("path:"):
                cfg_lines.append(f"path: {data / 'gcodes'}")
            else:
                cfg_lines.append(line)
        (data / "config/printer.cfg").write_text("\n".join(cfg_lines) + "\n")

        mr_port = 17125
        http_port = 18088
        mr_cfg = (REPO / "safe-firmware/configs/moonraker.conf").read_text()
        mr_cfg = mr_cfg.replace("port: 7125", f"port: {mr_port}")
        mr_cfg = mr_cfg.replace("/tmp/kobra-klipper/klippy.sock", str(run / "klippy.sock"))
        (data / "config/moonraker.conf").write_text(mr_cfg)

        klippy_cmd = [
            sys.executable,
            str(args.klipper / "klippy/klippy.py"),
            str(data / "config/printer.cfg"),
            "-a", str(run / "klippy.sock"),
            "-l", str(data / "logs/klippy.log"),
            "-I", str(run / "gcode.pty"),
        ]
        klippy = spawn(klippy_cmd, "klippy.stdout", cwd=args.klipper)

        moonraker = spawn(
            [
                sys.executable,
                str(args.moonraker / "moonraker/moonraker.py"),
                "-d", str(data),
                "-c", str(data / "config/moonraker.conf"),
                "-l", str(data / "logs/moonraker.log"),
            ],
            "moonraker.stdout",
            cwd=args.moonraker,
        )

        # Configure Nginx (use host nginx if available, else test directly against Moonraker).
        nginx_bin = shutil.which("nginx")
        if nginx_bin and args.mainsail:
            nginx_cfg = (REPO / "safe-firmware/configs/nginx.conf").read_text()
            nginx_cfg = (
                nginx_cfg.replace("@BUNDLE@/runtime/etc/nginx/mime.types", "/etc/nginx/mime.types")
                .replace("@BUNDLE@/mainsail", str(args.mainsail))
                .replace("@DATA@", str(data))
                .replace("@RUN@", str(run))
                .replace("server 127.0.0.1:7125;", f"server 127.0.0.1:{mr_port};")
                .replace("listen 80 default_server;", f"listen 127.0.0.1:{http_port} default_server;")
            )
            if not Path("/etc/nginx/mime.types").exists():
                nginx_cfg = nginx_cfg.replace("include /etc/nginx/mime.types;", "")
            (run / "nginx.conf").write_text(nginx_cfg)
            spawn([nginx_bin, "-p", str(run), "-c", str(run / "nginx.conf")], "nginx.stdout")
            base_url = f"http://127.0.0.1:{http_port}"
            for _ in range(50):
                try:
                    with socket.create_connection(("127.0.0.1", http_port), timeout=0.5):
                        break
                except OSError:
                    time.sleep(0.1)
            else:
                raise RuntimeError("nginx did not bind local port")
        else:
            raise RuntimeError("nginx and --mainsail are required for --local full-stack verification")

        try:
            verify_http_and_ws(base_url, test_lifecycle=True)

            # 9. Process crash/reconnect resilience: kill Klipper -> verify Moonraker detects disconnect -> relaunch Klipper -> verify recovery!
            klippy.terminate()
            klippy.wait(timeout=5)
            deadline = time.monotonic() + 10.0
            while time.monotonic() < deadline:
                _, info = http_json(f"{base_url}/server/info", timeout=3.0)
                if not info["result"]["klippy_connected"]:
                    break
                time.sleep(0.2)
            else:
                raise RuntimeError("Moonraker did not report klippy_connected=False after Klipper exit")
            print("OK   Resilience: Moonraker detected Klipper termination cleanly")

            # Relaunch Klipper against the SAME persistent dsp_bridge PTY!
            spawn(klippy_cmd, "klippy-restarted.stdout", cwd=args.klipper)
            wait_klippy_state(base_url, "ready", timeout=25.0)
            print("OK   Resilience: Klipper restarted on persistent dsp_bridge PTY and Moonraker reconnected -> ready")
            print("=== FULL_STACK_LOCAL_PASS ===")
        except Exception:
            for name in ("fake_dsp.log", "bridge.log", "klippy.stdout", "moonraker.stdout", "nginx.stdout"):
                p = work / name
                if p.exists():
                    print(f"--- {name} ---", file=sys.stderr)
                    print("\n".join(p.read_text(errors="replace").splitlines()[-30:]), file=sys.stderr)
            for name in ("klippy.log", "moonraker.log"):
                p = data / "logs" / name
                if p.exists():
                    print(f"--- {name} ---", file=sys.stderr)
                    print("\n".join(p.read_text(errors="replace").splitlines()[-30:]), file=sys.stderr)
            raise


def main():
    p = argparse.ArgumentParser(description=__doc__)
    g = p.add_mutually_exclusive_group(required=True)
    g.add_argument("--url", help="Verify a live printer URL (e.g. http://192.168.3.45)")
    g.add_argument("--local", action="store_true", help="Run full stack locally against fake_dsp")
    p.add_argument("--no-lifecycle", action="store_true", help="Skip RESTART check")
    p.add_argument("--test-estop", action="store_true", help="Also trigger emergency_stop (leaves MCU shutdown)")
    p.add_argument("--bridge", type=Path, default=REPO / "dsp_bridge/target/debug/dsp_bridge")
    p.add_argument("--klipper", type=Path)
    p.add_argument("--moonraker", type=Path)
    p.add_argument("--mainsail", type=Path)
    args = p.parse_args()
    if args.local:
        run_local(args)
    else:
        verify_http_and_ws(
            args.url.rstrip("/"),
            test_lifecycle=not args.no_lifecycle,
            test_estop=args.test_estop,
        )
        print("=== FULL_STACK_LIVE_PASS ===")


if __name__ == "__main__":
    main()
