#!/usr/bin/env python3
"""Klipper MCU serial protocol model for the local bridge Unix socket.

Supports both minimal config verification and full Kobra 2 Pro hardware
simulation (R528 200 MHz clock, 4-arg stock DSP config_stepper, steppers,
endstops, trsync, digital_out/soft-PWM, periodic analog_in room-temp
thermistors, and TMC2209 UART registers with CRC8).
"""

import argparse
import json
from pathlib import Path
import selectors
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


def tmc_crc8(data):
    crc = 0
    for b in data:
        for _ in range(8):
            if (crc >> 7) ^ (b & 1):
                crc = ((crc << 1) ^ 0x07) & 0xFF
            else:
                crc = (crc << 1) & 0xFF
            b >>= 1
    return crc


def tmc_strip_serial_bits(raw):
    """Extract 8-bit bytes from Klipper's 10-bit framed TMC UART bitstream."""
    bits = int.from_bytes(raw, "little")
    total_bits = len(raw) * 8
    out = bytearray()
    pos = 0
    while pos + 10 <= total_bits:
        if (bits >> pos) & 1:
            pos += 1
            continue
        byte = (bits >> (pos + 1)) & 0xFF
        stop = (bits >> (pos + 9)) & 1
        if stop == 1:
            out.append(byte)
            pos += 10
        else:
            pos += 1
    return bytes(out)


def tmc_add_serial_bits(data):
    """Encode 8-bit bytes into 10-bit framed TMC UART bitstream (exact Klipper format)."""
    out = 0
    pos = 0
    for d in data:
        b = (d << 1) | 0x200
        out |= b << pos
        pos += 10
    nbytes = (pos + 7) // 8
    return out.to_bytes(nbytes, "little")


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
    def __init__(
        self,
        blob,
        drop_first=False,
        minimal_config=False,
        full_hw=False,
        clock_freq=None,
    ):
        self.blob = blob
        dictionary = json.loads(zlib.decompress(blob))
        self.commands = {}
        for fmt, cmd_id in dictionary["commands"].items():
            name, *args = fmt.split()
            self.commands[cmd_id] = (name, tuple(arg.split("=")[1] for arg in args))
        self.responses = {key.split()[0]: val for key, val in dictionary["responses"].items()}
        self.frequency = clock_freq or dictionary["config"]["CLOCK_FREQ"]
        self.adc_max = dictionary["config"].get("ADC_MAX", 4095)
        self.drop_first = drop_first
        self.minimal_config = minimal_config
        self.full_hw = full_hw
        self.clock_origin = time.monotonic_ns()
        self.input = bytearray()
        self._reset_state()

    def _reset_state(self):
        self.crc = None
        self.oids = None
        self.shutdown = False
        self.next_seq = 0
        self.need_sync = False
        self.need_valid = False
        self.stepper_pos = {}
        self.endstop_pins = {}  # oid -> pin
        self.analog_queries = {}  # oid -> (sample_count, rest_ticks, next_due_ns)
        self.tmc_regs = {}  # (addr, reg) -> u32
        self.tmc_ifcnt = {}  # addr -> u8

    def ticks(self):
        return (time.monotonic_ns() - self.clock_origin) * self.frequency // 1_000_000_000

    def response(self, name, *fields):
        return bytes((self.responses[name],)) + b"".join(
            bytes((len(field),)) + field if isinstance(field, bytes) else encode_integer(field)
            for field in fields
        )

    def _handle_tmcuart(self, oid, write_bytes, read_len):
        raw = tmc_strip_serial_bits(write_bytes)
        if not raw or read_len == 0:
            # Write request: [0xf5|0x05, addr, reg|0x80, d3, d2, d1, d0, crc]
            if len(raw) >= 8 and (raw[0] & 0x0F) == 0x05:
                addr = raw[1]
                reg = raw[2] & 0x7F
                if raw[2] & 0x80:
                    val = int.from_bytes(raw[3:7], "big")
                    self.tmc_regs[(addr, reg)] = val
                    self.tmc_ifcnt[addr] = (self.tmc_ifcnt.get(addr, 0) + 1) & 0xFF
            return self.response("tmcuart_response", oid, b"")
        # Read request: [0xf5|0x05, addr, reg, crc]
        addr = raw[1] if len(raw) >= 3 else 0
        reg = raw[2] & 0x7F if len(raw) >= 3 else 0
        if reg == 0x06:  # IOIN: VERSION=0x21 in top byte
            val = 0x21000000
        elif reg == 0x02:  # IFCNT
            val = self.tmc_ifcnt.get(addr, 0)
        elif reg == 0x6F:  # DRV_STATUS (standstill bit set)
            val = 0x80000000
        elif reg == 0x00:  # GCONF
            val = self.tmc_regs.get((addr, reg), 0x00000040)
        else:
            val = self.tmc_regs.get((addr, reg), 0)
        reply = bytes((0x05, 0xFF, reg)) + val.to_bytes(4, "big")
        reply += bytes((tmc_crc8(reply),))
        framed = tmc_add_serial_bits(reply)
        return self.response("tmcuart_response", oid, framed[:read_len])

    def poll_periodic(self):
        """Emit scheduled periodic analog_in_state responses when due."""
        if not self.full_hw or self.shutdown:
            return []
        now_ns = time.monotonic_ns()
        packets = []
        for oid, info in list(self.analog_queries.items()):
            sample_count, rest_ticks, next_due_ns = info
            if now_ns >= next_due_ns:
                period_ns = max(50_000_000, rest_ticks * 1_000_000_000 // self.frequency)
                next_due_ns = now_ns + period_ns
                self.analog_queries[oid] = (sample_count, rest_ticks, next_due_ns)
                next_clock = (self.ticks() + rest_ticks) & 0xFFFFFFFF
                # ~25C for 100K NTC with 4.7K pullup: 100 / 104.7 ~= 0.9551
                adc_val = int(round(sample_count * self.adc_max * 0.9551))
                payload = self.response("analog_in_state", oid, next_clock, adc_val)
                packets.append(frame(self.next_seq, payload))
        return packets

    def dispatch(self, name, args):
        if self.minimal_config:
            if name == "allocate_oids" and args != [0]:
                raise ValueError("the minimal profile must allocate zero OIDs")
            if name == "finalize_config" and args != [zlib.crc32(b"allocate_oids count=0")]:
                raise ValueError("unexpected minimal profile configuration CRC")
        print(name, flush=True)
        if name == "identify":
            offset, count = args
            return self.response(
                "identify_response", offset, self.blob[offset : offset + min(count, 40)]
            )
        if name == "get_uptime":
            return self.response("uptime", *divmod(self.ticks(), 1 << 32))
        if name == "get_clock":
            return self.response("clock", self.ticks() & 0xFFFFFFFF)
        if name == "get_config":
            return self.response(
                "config", int(self.crc is not None), self.crc or 0, 2048, int(self.shutdown)
            )
        if name == "allocate_oids":
            (self.oids,) = args
        elif name == "finalize_config" and self.oids is not None:
            (self.crc,) = args
        elif name == "debug_ping":
            return self.response("pong", *args)
        elif name == "emergency_stop":
            self.shutdown = True
            return self.response("shutdown", self.ticks() & 0xFFFFFFFF, 8)
        elif name == "clear_shutdown":
            self.shutdown = False
        elif name in ("config_reset", "reset"):
            self._reset_state()
        elif self.full_hw:
            if name == "config_stepper":
                # Verify 4-arg stock DSP format (no step_pulse_ticks leaked through!).
                assert len(args) == 4, f"expected 4-arg DSP config_stepper, got {args}"
                self.stepper_pos[args[0]] = 0
            elif name == "config_endstop":
                self.endstop_pins[args[0]] = args[1]
            elif name in (
                "reset_step_clock",
                "queue_step",
                "set_next_step_dir",
                "stepper_stop_on_trigger",
                "config_digital_out",
                "update_digital_out",
                "set_digital_out",
                "set_digital_out_pwm_cycle",
                "queue_digital_out",
                "endstop_home",
                "config_trsync",
                "trsync_start",
                "trsync_set_timeout",
                "config_analog_in",
                "config_tmcuart",
                # Idle runout switch, no transitions simulated.
                "config_buttons", "buttons_add", "buttons_query", "buttons_ack",
                "debug_nop",
            ):
                pass
            elif name == "stepper_get_position":
                oid = args[0]
                return self.response("stepper_position", oid, self.stepper_pos.get(oid, 0))
            elif name == "endstop_query_state":
                oid = args[0]
                # Active-low X/Y endstops (PE8=136, PE13=141) idle high (1); PG9 probe idles low (0).
                pin_val = 1 if self.endstop_pins.get(oid) in (136, 141) else 0
                return self.response("endstop_state", oid, 0, self.ticks() & 0xFFFFFFFF, pin_val)
            elif name == "trsync_trigger":
                oid, reason = args
                return self.response("trsync_state", oid, 0, reason, self.ticks() & 0xFFFFFFFF)
            elif name == "query_analog_in":
                oid, _clock, _sample_ticks, sample_count, rest_ticks, *_ = args
                self.analog_queries[oid] = (sample_count, rest_ticks, time.monotonic_ns())
            elif name == "tmcuart_send":
                oid, write_bytes, read_len = args
                return self._handle_tmcuart(oid, write_bytes, read_len)
            else:
                raise ValueError(f"{name} has no simulated behavior")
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
                    value, pos = payload[pos + 1 : end], end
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
                del self.input[: sync + 1]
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
            if (
                not valid
                or packet[-1] != SYNC
                or crc16(packet[:-3]) != int.from_bytes(packet[-3:-1], "big")
            ):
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
            was_reset = False
            for name, args in self.decode_commands(packet[2:-3]):
                response = self.dispatch(name, args)
                if name == "reset":
                    was_reset = True
                    break
                if response:
                    yield frame(self.next_seq, response)
            if not was_reset:
                yield frame(self.next_seq)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("socket", type=Path)
    parser.add_argument("dictionary", type=Path, help="factory compressed identify blob")
    parser.add_argument("--drop-first", action="store_true")
    parser.add_argument("--minimal-config", action="store_true")
    parser.add_argument("--full-hw", action="store_true")
    parser.add_argument("--clock-freq", type=int, default=None)
    args = parser.parse_args()
    clock_freq = args.clock_freq or (200_000_000 if args.full_hw else None)
    dsp = FakeDsp(
        args.dictionary.read_bytes(),
        drop_first=args.drop_first,
        minimal_config=args.minimal_config,
        full_hw=args.full_hw,
        clock_freq=clock_freq,
    )
    with socket.socket(socket.AF_UNIX) as server:
        server.bind(str(args.socket))
        server.listen(1)
        try:
            conn, _ = server.accept()
            conn.setblocking(False)
            with conn, selectors.DefaultSelector() as sel:
                sel.register(conn, selectors.EVENT_READ)
                try:
                    while True:
                        events = sel.select(timeout=0.05)
                        if events:
                            data = conn.recv(4096)
                            if not data:
                                break
                            for packet in dsp.feed(data):
                                conn.sendall(packet)
                        for packet in dsp.poll_periodic():
                            conn.sendall(packet)
                except (BrokenPipeError, ConnectionResetError):
                    pass
        finally:
            args.socket.unlink(missing_ok=True)


if __name__ == "__main__":
    main()
