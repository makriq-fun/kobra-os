#!/usr/bin/env python3
"""Klipper MCU serial protocol model for the local bridge Unix socket."""

import argparse
import json
from pathlib import Path
import socket
import time
import zlib

MIN_FRAME = 5
MAX_FRAME = 64
SYNC = 0x7E


def crc16(data):
    crc = 0xFFFF
    for byte in data:
        value = byte ^ (crc & 0xFF)
        value ^= (value & 0xF) << 4
        crc = (((value << 8) | (crc >> 8)) ^ (value >> 4) ^ (value << 3)) & 0xFFFF
    return crc


def encode_integer(value):
    out = bytearray()
    for shift, bound in ((28, 0xC000000), (21, 0x180000), (14, 0x3000), (7, 0x60)):
        if not -bound // 3 <= value < bound:
            out.append((value >> shift) & 0x7F | 0x80)
    out.append(value & 0x7F)
    return bytes(out)


def take_integer(data, pos):
    if pos >= len(data):
        raise ValueError("truncated integer")
    first = data[pos]
    value = first & 0x7F
    if first & 0x60 == 0x60:
        value |= ~0x7F
    for index in range(5):
        if pos >= len(data):
            raise ValueError("truncated integer")
        byte = data[pos]
        pos += 1
        if index:
            value = (value << 7) | (byte & 0x7F)
        if not byte & 0x80:
            return value, pos
    raise ValueError("integer exceeds five bytes")


def frame(seq, payload=b""):
    if len(payload) > MAX_FRAME - MIN_FRAME:
        raise ValueError("oversized payload")
    body = bytes((len(payload) + MIN_FRAME, 0x10 | seq)) + payload
    return body + crc16(body).to_bytes(2, "big") + bytes((SYNC,))


class FakeDsp:
    def __init__(self, blob, drop_first=False, minimal_config=False):
        self.blob = blob
        dictionary = json.loads(zlib.decompress(blob))
        self.commands = {}
        for fmt, cmd_id in dictionary["commands"].items():
            name, *args = fmt.split()
            self.commands[cmd_id] = (name, tuple(arg.split("=")[1] for arg in args))
        self.responses = {key.split()[0]: val for key, val in dictionary["responses"].items()}
        self.frequency = dictionary["config"]["CLOCK_FREQ"]
        self.crc = None
        self.oids = None
        self.shutdown = False
        self.clock_origin = time.monotonic_ns()
        self.next_seq = 0
        self.drop_first = drop_first
        self.minimal_config = minimal_config
        self.input = bytearray()
        self.need_sync = False
        self.need_valid = False

    def ticks(self):
        return (time.monotonic_ns() - self.clock_origin) * self.frequency // 1_000_000_000

    def response(self, name, *fields):
        return bytes((self.responses[name],)) + b"".join(
            bytes((len(field),)) + field if isinstance(field, bytes) else encode_integer(field)
            for field in fields
        )

    def dispatch(self, name, args):
        if self.minimal_config:
            if name == "allocate_oids" and args != [0]:
                raise ValueError("the minimal profile must allocate zero OIDs")
            if name == "finalize_config" and args != [zlib.crc32(b"allocate_oids count=0")]:
                raise ValueError("unexpected minimal profile configuration CRC")
        print(name, flush=True)
        if name == "identify":
            offset, count = args
            return self.response("identify_response", offset, self.blob[offset:offset + min(count, 40)])
        if name == "get_uptime":
            return self.response("uptime", *divmod(self.ticks(), 1 << 32))
        if name == "get_clock":
            return self.response("clock", self.ticks() & 0xFFFFFFFF)
        if name == "get_config":
            return self.response("config", int(self.crc is not None), self.crc or 0, 500, int(self.shutdown))
        if name == "allocate_oids":
            self.oids, = args
        elif name == "finalize_config" and self.oids is not None:
            self.crc, = args
        elif name == "ping":
            return self.response("pong", *args)
        elif name == "emergency_stop":
            self.shutdown = True
            return self.response("shutdown", self.ticks() & 0xFFFFFFFF, 0)
        elif name == "clear_shutdown":
            self.shutdown = False
        elif name in ("config_reset", "reset"):
            self.crc = self.oids = None
            self.shutdown = False
        else:
            raise ValueError(f"{name} has no simulated behavior")
        return b""

    def decode_commands(self, payload):
        pos = 0
        while pos < len(payload):
            cmd = payload[pos]
            pos += 1
            if cmd not in self.commands:
                raise ValueError(f"unknown command ID {cmd}")
            name, formats = self.commands[cmd]
            args = []
            for fmt in formats:
                if fmt.endswith("s"):
                    if pos >= len(payload) or pos + 1 + payload[pos] > len(payload):
                        raise ValueError("truncated byte field")
                    end = pos + 1 + payload[pos]
                    value, pos = payload[pos + 1:end], end
                else:
                    value, pos = take_integer(payload, pos)
                    if fmt in ("%u", "%hu", "%c"):
                        value &= 0xFFFFFFFF
                        maximum = {"%u": 0xFFFFFFFF, "%hu": 0xFFFF, "%c": 0xFF}[fmt]
                        if value > maximum:
                            raise ValueError(f"integer outside {fmt}")
                args.append(value)
            yield name, args

    def feed(self, data):
        self.input.extend(data)
        while self.input:
            if self.need_sync:
                sync = self.input.find(SYNC)
                if sync < 0:
                    self.input.clear()
                    break
                del self.input[:sync + 1]
                self.need_sync = False
                continue
            if self.input[0] == SYNC:
                del self.input[0]
                continue
            if len(self.input) < MIN_FRAME:
                break
            length, dest = self.input[:2]
            valid = MIN_FRAME <= length <= MAX_FRAME and dest & 0xF0 == 0x10
            if valid and len(self.input) < length:
                break
            packet = self.input[:length]
            if not valid or packet[-1] != SYNC or crc16(packet[:-3]) != int.from_bytes(packet[-3:-1], "big"):
                self.need_sync = True
                if not self.need_valid:
                    self.need_valid = True
                    yield frame(self.next_seq)
                continue
            self.need_valid = False
            del self.input[:length]
            if dest & 0xF != self.next_seq:
                yield frame(self.next_seq)
                continue
            if self.drop_first:
                print("fault: dropped first accepted block", flush=True)
                self.drop_first = False
                continue
            self.next_seq = (self.next_seq + 1) & 0xF
            for name, args in self.decode_commands(packet[2:-3]):
                response = self.dispatch(name, args)
                if response:
                    yield frame(self.next_seq, response)
            yield frame(self.next_seq)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("socket", type=Path)
    parser.add_argument("dictionary", type=Path, help="factory compressed identify blob")
    parser.add_argument("--drop-first", action="store_true")
    parser.add_argument("--minimal-config", action="store_true")
    args = parser.parse_args()
    dsp = FakeDsp(args.dictionary.read_bytes(), args.drop_first, args.minimal_config)
    with socket.socket(socket.AF_UNIX) as server:
        server.bind(str(args.socket))
        server.listen(1)
        try:
            conn, _ = server.accept()
            with conn:
                try:
                    while data := conn.recv(4096):
                        for packet in dsp.feed(data):
                            conn.sendall(packet)
                except (BrokenPipeError, ConnectionResetError):
                    pass
        finally:
            args.socket.unlink()


if __name__ == "__main__":
    main()
