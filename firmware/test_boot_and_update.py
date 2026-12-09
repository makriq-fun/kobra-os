"""Unit tests for the zero-dependency Kobra OS boot manager and atomic A/B updater."""

import hashlib
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest

SAFE_DIR = Path(__file__).resolve().parent
BOOT_SH = SAFE_DIR / "system/kobra-boot.sh"
UPDATE_SH = SAFE_DIR / "system/kobra-update.sh"


def make_slot(slot_dir: Path, version: str = "0.3.0") -> None:
    (slot_dir / "bin").mkdir(parents=True, exist_ok=True)
    (slot_dir / "system").mkdir(parents=True, exist_ok=True)
    for name in ("dsp_bridge", "kobra-supervisor"):
        p = slot_dir / "bin" / name
        p.write_text(f"#!/bin/sh\necho {name} {version}\n")
        p.chmod(0o755)
    (slot_dir / "version.json").write_text(
        f'{{"version":"{version}","board":"trigorilla-spe-a-r528","kernel":"5.4.61-ab619"}}\n'
    )
    lines = []
    for rel in ("bin/dsp_bridge", "bin/kobra-supervisor", "version.json"):
        digest = hashlib.sha256((slot_dir / rel).read_bytes()).hexdigest()
        lines.append(f"{digest}  {rel}\n")
    (slot_dir / "manifest.sha256").write_text("".join(lines))


def make_update_tarball(out_tar: Path, version: str = "0.3.1") -> Path:
    with tempfile.TemporaryDirectory() as td:
        src = Path(td) / "pkg"
        make_slot(src, version=version)
        with tarfile.open(out_tar, "w:gz") as tf:
            for item in sorted(src.rglob("*")):
                tf.add(item, arcname=item.relative_to(src))
    sha = hashlib.sha256(out_tar.read_bytes()).hexdigest()
    sha_path = out_tar.with_name(out_tar.name.replace(".tar.gz", ".sha256"))
    sha_path.write_text(f"{sha}  {out_tar.name}\n")
    return sha_path


class BootManagerTests(unittest.TestCase):
    def setUp(self):
        self.td = tempfile.TemporaryDirectory()
        self.root = Path(self.td.name)
        self.boot_dir = self.root / "etc/kobra-boot"
        self.state_dir = self.boot_dir / "state"
        self.udisk = self.root / "udisk"
        self.run_dir = self.root / "run"
        self.stock_rc = self.root / "rom_rc.local"
        self.target_rc = self.root / "etc_rc.local"
        self.stock_rc.write_text("#!/bin/sh\n/app/app &\n")
        self.target_rc.write_text("#!/bin/sh\n/etc/kobra-boot/boot.sh\n")
        self.state_dir.mkdir(parents=True)
        (self.udisk / "kobra-os/slots").mkdir(parents=True)
        (self.udisk / "kobra-os/data/config").mkdir(parents=True)
        (self.udisk / "kobra-os/data/config/printer.cfg").write_text("# user config\n")

    def tearDown(self):
        self.td.cleanup()

    def run_boot(self, usb_dir: Path | None = None) -> str:
        env = os.environ.copy()
        env.update(
            {
                "KOBRA_BOOT_DIR": str(self.boot_dir),
                "KOBRA_UDISK": str(self.udisk),
                "KOBRA_RUN_DIR": str(self.run_dir),
                "KOBRA_STOCK_RC": str(self.stock_rc),
                "KOBRA_TARGET_RC": str(self.target_rc),
                "KOBRA_BOOT_DRY_RUN": "1",
            }
        )
        if usb_dir is not None:
            env["KOBRA_USB_TEST_DIR"] = str(usb_dir)
        res = subprocess.run(
            ["/bin/sh", str(BOOT_SH)],
            env=env,
            capture_output=True,
            text=True,
            check=True,
        )
        return res.stdout.strip()

    def test_normal_boot_and_power_cut_safety(self):
        make_slot(self.udisk / "kobra-os/slots/a", "0.3.0")
        (self.state_dir / "mode").write_text("kobra\n")
        (self.state_dir / "active_slot").write_text("a\n")
        (self.state_dir / "boot_attempts").write_text("0\n")

        out = self.run_boot()
        self.assertEqual(out, "BOOT_KOBRA slot=a attempt=1")
        self.assertEqual((self.state_dir / "boot_attempts").read_text().strip(), "0")

        # Repeated cold boots, even interrupted before readiness, do not count as failures.
        for _ in range(3):
            self.assertEqual(self.run_boot(), "BOOT_KOBRA slot=a attempt=1")
        self.assertEqual((self.state_dir / "mode").read_text().strip(), "kobra")

    def test_one_shot_request_returns_to_stock_on_next_boot(self):
        make_slot(self.udisk / "kobra-os/slots/a")
        (self.state_dir / "mode").write_text("once\n")
        self.assertEqual(self.run_boot(), "BOOT_KOBRA slot=a attempt=1")
        self.assertEqual(self.run_boot(), "BOOT_STOCK mode=stock")

    def test_usb_forced_stock_recovery_overrides_corrupt_slot(self):
        # Slot a does not even exist, yet mode=kobra -> USB recovery must cleanly boot stock.
        (self.state_dir / "mode").write_text("kobra\n")
        (self.state_dir / "active_slot").write_text("a\n")
        usb = self.root / "usb"
        usb.mkdir()
        (usb / "KOBRA_RECOVERY_STOCK").write_text("")

        out = self.run_boot(usb_dir=usb)
        self.assertEqual(out, "BOOT_STOCK usb-recovery-stock")
        self.assertEqual((self.state_dir / "mode").read_text().strip(), "stock")

    def test_usb_uninstall_restores_stock_rc_local_and_keeps_user_data(self):
        (self.state_dir / "mode").write_text("kobra\n")
        usb = self.root / "usb"
        usb.mkdir()
        (usb / "KOBRA_UNINSTALL.txt").write_text("")

        out = self.run_boot(usb_dir=usb)
        self.assertEqual(out, "BOOT_STOCK usb-uninstall")
        self.assertEqual(self.target_rc.read_text(), self.stock_rc.read_text())
        self.assertTrue((self.udisk / "kobra-os/data/config/printer.cfg").is_file())

    def test_pending_update_auto_rollback_after_two_failures(self):
        make_slot(self.udisk / "kobra-os/slots/a", "0.3.0")
        make_slot(self.udisk / "kobra-os/slots/b", "0.3.1")
        (self.state_dir / "mode").write_text("kobra\n")
        (self.state_dir / "active_slot").write_text("a\n")
        (self.state_dir / "pending_slot").write_text("b\n")
        (self.state_dir / "trial_attempts").write_text("2\n")

        out = self.run_boot()
        self.assertEqual(out, "BOOT_KOBRA slot=a attempt=1")
        self.assertFalse((self.state_dir / "pending_slot").exists())

    def test_boot_loop_rolls_back_to_fallback_then_stock(self):
        make_slot(self.udisk / "kobra-os/slots/a", "0.3.0")
        make_slot(self.udisk / "kobra-os/slots/b", "0.2.9")
        (self.state_dir / "mode").write_text("kobra\n")
        (self.state_dir / "active_slot").write_text("a\n")
        (self.state_dir / "fallback_slot").write_text("b\n")
        (self.state_dir / "boot_attempts").write_text("3\n")

        # First: auto-rollback to fallback slot b.
        self.assertEqual(self.run_boot(), "BOOT_KOBRA slot=b attempt=1")
        self.assertEqual((self.state_dir / "active_slot").read_text().strip(), "b")

        # If b also boot-loops 3 times with no fallback left: fall back to stock!
        (self.state_dir / "boot_attempts").write_text("3\n")
        self.assertEqual(self.run_boot(), "BOOT_STOCK boot-loop-fallback-stock")
        self.assertEqual((self.state_dir / "mode").read_text().strip(), "stock")

    def test_corrupt_slot_falls_back_to_valid_fallback(self):
        make_slot(self.udisk / "kobra-os/slots/a", "0.3.0")
        make_slot(self.udisk / "kobra-os/slots/b", "0.2.9")
        # Tamper with slot a binary so manifest.sha256 fails.
        (self.udisk / "kobra-os/slots/a/bin/dsp_bridge").write_text("CORRUPTED")
        (self.state_dir / "mode").write_text("kobra\n")
        (self.state_dir / "active_slot").write_text("a\n")
        (self.state_dir / "fallback_slot").write_text("b\n")
        (self.state_dir / "boot_attempts").write_text("0\n")

        self.assertEqual(self.run_boot(), "BOOT_KOBRA slot=b attempt=1")

    def test_atomic_ab_update_and_sha256_rejection(self):
        make_slot(self.udisk / "kobra-os/slots/a", "0.3.0")
        make_slot(self.udisk / "kobra-os/slots/b", "0.2.9")
        (self.state_dir / "mode").write_text("kobra\n")
        (self.state_dir / "active_slot").write_text("a\n")
        (self.state_dir / "fallback_slot").write_text("b\n")
        (self.state_dir / "boot_attempts").write_text("0\n")

        pkg = self.root / "kobra-fw-update.tar.gz"
        sha_file = make_update_tarball(pkg, version="0.3.1")
        env = os.environ.copy()
        env.update(
            {
                "KOBRA_BOOT_DIR": str(self.boot_dir),
                "KOBRA_UDISK": str(self.udisk),
                "KOBRA_RUN_DIR": str(self.run_dir),
                "KOBRA_UPDATE_SKIP_HW_CHECK": "1",
            }
        )

        # Apply valid update -> stages into slot b, sets pending_slot=b, keeps user data intact.
        subprocess.run(["/bin/sh", str(UPDATE_SH), "auto", str(pkg)], env=env, check=True)
        self.assertEqual((self.state_dir / "active_slot").read_text().strip(), "a")
        self.assertEqual((self.state_dir / "pending_slot").read_text().strip(), "b")
        self.assertFalse((self.state_dir / "fallback_slot").exists())
        self.assertEqual(
            (self.udisk / "kobra-os/data/config/printer.cfg").read_text(),
            "# user config\n",
        )
        # Next boot runs trial boot of slot b!
        self.assertEqual(self.run_boot(), "BOOT_KOBRA slot=b attempt=1")

        (self.state_dir / "trial_attempts").write_text("2\n")
        self.assertEqual(self.run_boot(), "BOOT_KOBRA slot=a attempt=1")
        subprocess.run(["/bin/sh", str(UPDATE_SH), "auto", str(pkg)], env=env, check=True)
        self.assertFalse((self.state_dir / "pending_slot").exists())

        # Tampered archive must be rejected without touching slots.
        sha_file.write_text("0" * 64 + "  kobra-fw-update.tar.gz\n")
        bad = subprocess.run(
            ["/bin/sh", str(UPDATE_SH), "apply", str(pkg)],
            env=env,
            capture_output=True,
            text=True,
        )
        self.assertNotEqual(bad.returncode, 0)
        self.assertIn("SHA-256 mismatch", bad.stderr)


if __name__ == "__main__":
    unittest.main()
