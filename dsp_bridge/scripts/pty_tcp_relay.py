#!/usr/bin/env python3
"""Expose a TCP byte stream as a local PTY for Klipper's serial: option."""
import argparse
import os
import pty
import select
import socket
import sys
import time
import tty


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--tcp", default="127.0.0.1:7788")
    ap.add_argument("--link", default="/tmp/klipper-pty")
    a = ap.parse_args()
    host, port = a.tcp.rsplit(":", 1)
    master, slave = pty.openpty()
    tty.setraw(master)
    tty.setraw(slave)
    slave_name = os.ttyname(slave)
    try:
        os.unlink(a.link)
    except FileNotFoundError:
        pass
    os.symlink(slave_name, a.link)
    print(f"relay: {a.link} -> {slave_name} -> {a.tcp}", flush=True)
    s = socket.create_connection((host, int(port)))
    s.setblocking(False)
    os.set_blocking(master, False)
    try:
        while True:
            r, _, _ = select.select([master, s], [], [], 1.0)
            for fd in r:
                if fd == master:
                    try:
                        data = os.read(master, 4096)
                    except BlockingIOError:
                        continue
                    if not data:
                        return
                    print(f"relay: klippy->dsp {len(data)} {data.hex()}", flush=True)
                    s.sendall(data)
                else:
                    data = s.recv(4096)
                    if not data:
                        return
                    print(f"relay: dsp->klippy {len(data)} {data.hex()}", flush=True)
                    os.write(master, data)
    finally:
        try:
            os.unlink(a.link)
        except FileNotFoundError:
            pass


if __name__ == "__main__":
    main()
