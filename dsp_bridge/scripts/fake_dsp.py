#!/usr/bin/env python3
"""Minimal Klipper MCU emulator for host-side integration tests.

It speaks the same serial framing as the factory DSP and serves the real
dictionary extracted from dsp0A.  It is *not* a hardware model: it exists to
prove that Klipper 28f60f7e can identify, configure and clock-sync through the
same byte stream the bridge carries.
"""
import argparse
import json
import socket
import time

MESSAGE_MIN = 5
MESSAGE_MAX = 64
SYNC = 0x7e


def crc16(data: bytes) -> int:
    crc = 0xffff
    for b in data:
        d = b ^ (crc & 0xff)
        d ^= (d & 0x0f) << 4
        crc = (((d << 8) | (crc >> 8)) ^ (d >> 4) ^ (d << 3)) & 0xffff
    return crc & 0xffff


def enc_uint(v: int) -> bytes:
    out = bytearray()
    if v >= 0x0c000000:
        out.append(((v >> 28) & 0x7f) | 0x80)
    if v >= 0x00180000:
        out.append(((v >> 21) & 0x7f) | 0x80)
    if v >= 0x00003000:
        out.append(((v >> 14) & 0x7f) | 0x80)
    if v >= 0x00000060:
        out.append(((v >> 7) & 0x7f) | 0x80)
    out.append(v & 0x7f)
    return bytes(out)


def dec_uint(buf: bytes, pos: int):
    v = 0
    while True:
        c = buf[pos]
        pos += 1
        v = (v << 7) | (c & 0x7f)
        if not c & 0x80:
            return v, pos


def frame(seq: int, payload: bytes) -> bytes:
    body = bytes([len(payload) + 5, (seq & 0x0f) | 0x10]) + payload
    c = crc16(body)
    return body + bytes([c >> 8, c & 0xff, SYNC])


def ack(seq: int) -> bytes:
    body = bytes([5, (seq & 0x0f) | 0x10])
    c = crc16(body)
    return body + bytes([c >> 8, c & 0xff, SYNC])


class FakeDsp:
    def __init__(self, dictionary: dict):
        self.dictionary = json.dumps(dictionary, separators=(",", ":")).encode()
        self.commands = {k.split()[0]: v for k, v in dictionary["commands"].items()}
        self.responses = {k.split()[0]: v for k, v in dictionary["responses"].items()}
        self.is_config = 0
        self.crc = 0
        self.start = time.monotonic()
        self.received = []

    def clock64(self) -> int:
        return int((time.monotonic() - self.start) * 180_000_000)

    def handle(self, payload: bytes) -> bytes:
        cmd = payload[0]
        name = next((k for k, v in self.commands.items() if v == cmd), None)
        self.received.append(name or cmd)
        if name == "identify":
            pos = 1
            offset, pos = dec_uint(payload, pos)
            count = payload[pos]
            chunk = self.dictionary[offset:offset + count]
            out = bytes([self.responses["identify_response"]]) + enc_uint(offset) + bytes([len(chunk)]) + chunk
            return out
        if name == "get_uptime":
            c = self.clock64()
            return bytes([self.responses["uptime"]]) + enc_uint(c >> 32) + enc_uint(c & 0xffffffff)
        if name == "get_clock":
            return bytes([self.responses["clock"]]) + enc_uint(self.clock64() & 0xffffffff)
        if name == "get_config":
            return (bytes([self.responses["config"], self.is_config])
                    + enc_uint(self.crc) + enc_uint(1000) + b"\x00")
        if name == "finalize_config":
            pos = 1
            self.crc, pos = dec_uint(payload, pos)
            self.is_config = 1
            print(f"fake_dsp: finalize_config crc=0x{self.crc:08x}")
            return b""
        if name == "reset":
            self.is_config = 0
            self.crc = 0
            print("fake_dsp: reset")
            return b""
        if name == "allocate_oids":
            return b""
        # Config/init commands are accepted silently.
        return b""


def serve(port: int, dictionary_path: str):
    with open(dictionary_path, "r", encoding="utf-8") as f:
        d = json.load(f)
    dsp = FakeDsp(d)
    srv = socket.socket()
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", port))
    srv.listen(1)
    print(f"fake_dsp: listening on 127.0.0.1:{port}")
    conn, addr = srv.accept()
    print(f"fake_dsp: client {addr}")
    buf = bytearray()
    while True:
        data = conn.recv(4096)
        if not data:
            break
        buf.extend(data)
        while True:
            if len(buf) < 2:
                break
            ln = buf[0]
            if ln < MESSAGE_MIN or ln > MESSAGE_MAX:
                del buf[0]
                continue
            if len(buf) < ln:
                break
            if buf[ln - 1] != SYNC or crc16(buf[:ln - 3]) != int.from_bytes(buf[ln - 3:ln - 1], "big"):
                del buf[0]
                continue
            pkt = bytes(buf[:ln])
            del buf[:ln]
            payload = pkt[2:-3]
            print(f"fake_dsp: rx seq={pkt[1]:02x} id={payload[0] if payload else -1} len={ln}", flush=True)
            ack_seq = ((pkt[1] + 1) & 0x0f) | 0x10
            conn.sendall(ack(ack_seq))
            resp = dsp.handle(payload)
            if resp:
                out = frame(ack_seq, resp)
                print(f"fake_dsp: tx {out.hex()}", flush=True)
                conn.sendall(out)
    conn.close()


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=7788)
    ap.add_argument("--dictionary", default="../artifacts/fw_analysis/dsp/dsp_dictionary.json")
    a = ap.parse_args()
    serve(a.port, a.dictionary)
