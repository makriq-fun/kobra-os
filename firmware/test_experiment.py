#!/usr/bin/env python3
"""Exercise the external guard with fake guests and real local process failures."""

import os
import selectors
import signal
import socket
import subprocess
import sys
import time
import unittest


def terminate_guest(guest):
    try:
        # Simulate resetting the entire guest, even when its init is stalled.
        os.killpg(guest.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    guest.wait(timeout=2)


class ExternalGuard:
    """Stand-in for the controller outside the test boot domain."""

    def __init__(self):
        self.armed = False
        self.ready = False
        self.boots = []

    def next_boot(self):
        boot = "experiment" if self.armed else "stock"
        self.armed = False
        self.boots.append(boot)
        return boot

    def begin(self, fault, duration=0.25, lease=0.12):
        if self.next_boot() == "stock":
            return "stock"
        self.ready = False
        started = time.monotonic()
        deadline = started + duration
        self.last_pulse = started
        return self.run_guest(fault, deadline, lease)

    def run_guest(self, fault, deadline, lease):
        control, guest_socket = socket.socketpair(type=socket.SOCK_SEQPACKET)
        with control, guest_socket:
            guest = subprocess.Popen(
                [sys.executable, __file__, "--guest", fault, str(guest_socket.fileno())],
                start_new_session=True, pass_fds=(guest_socket.fileno(),),
                stdin=subprocess.DEVNULL,
            )
            guest_socket.close()
            try:
                return self.wait_for_guest(control, deadline, lease)
            finally:
                terminate_guest(guest)
                self.next_boot()

    def wait_for_guest(self, control, deadline, lease):
        with selectors.DefaultSelector() as selector:
            selector.register(control, selectors.EVENT_READ)
            while True:
                now = time.monotonic()
                if now >= deadline:
                    return "deadline"
                if now >= self.last_pulse + lease:
                    return "lease-lost"
                if not selector.select(min(deadline, self.last_pulse + lease) - now):
                    continue
                event = control.recv(64)
                if event == b"":
                    return "guest-exit"
                if event == b"ready":
                    self.ready = True
                elif event == b"heartbeat" and self.ready:
                    self.last_pulse = time.monotonic()
                elif event == b"worker-exit" and self.ready:
                    return "worker-exit"
                elif event == b"reset":
                    return "unexpected-reset"
                else:
                    return "invalid-event"


def guest_main(fault, fd):
    with socket.socket(fileno=fd) as control:
        run_worker(fault, control)


def run_worker(fault, control):
    if fault == "startup":
        time.sleep(60)
        return
    if fault == "worker":
        worker = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
    control.sendall(b"ready")
    time.sleep(0.025)
    if fault == "worker":
        worker.kill()
        worker.wait()
        control.sendall(b"worker-exit")
    elif fault == "radio":
        time.sleep(60)
    elif fault == "init":
        os.kill(os.getpid(), signal.SIGKILL)
    elif fault == "hang":
        os.kill(os.getpid(), signal.SIGSTOP)
    elif fault == "reboot":
        control.sendall(b"reset")
    elif fault == "healthy":
        while True:
            control.sendall(b"heartbeat")
            time.sleep(0.01)


class ExperimentTests(unittest.TestCase):
    def test_stock_is_default(self):
        guard = ExternalGuard()
        self.assertEqual(guard.begin("healthy"), "stock")
        self.assertEqual(guard.boots, ["stock"])

    def test_fault_matrix_and_consumption(self):
        cases = {
            "startup": "lease-lost",
            "worker": "worker-exit",
            "radio": "lease-lost",
            "init": "guest-exit",
            "hang": "lease-lost",
            "reboot": "unexpected-reset",
            "healthy": "deadline",
        }
        for fault, expected in cases.items():
            with self.subTest(fault=fault):
                guard = ExternalGuard()
                guard.armed = True
                self.assertEqual(guard.begin(fault, duration=6, lease=2), expected)
                self.assertEqual(guard.ready, fault != "startup")
                self.assertEqual(guard.boots, ["experiment", "stock"])
                self.assertEqual(guard.begin("healthy"), "stock")


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--guest":
        guest_main(sys.argv[2], int(sys.argv[3]))
    else:
        unittest.main()
