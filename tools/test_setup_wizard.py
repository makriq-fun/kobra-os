"""Unit tests for the minimalist Kobra OS setup wizard (tools/kobra-setup.py)."""

import hashlib
import importlib.util
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest import mock

TOOLS_DIR = Path(__file__).resolve().parent
WIZARD_PATH = TOOLS_DIR / "kobra-setup.py"

_spec = importlib.util.spec_from_file_location("kobra_setup", WIZARD_PATH)
assert _spec and _spec.loader
kobra_setup = importlib.util.module_from_spec(_spec)
sys.modules["kobra_setup"] = kobra_setup
_spec.loader.exec_module(kobra_setup)


def make_fake_package(pkg_dir: Path, version: str = "1.1.2", board: str = kobra_setup.QUALIFIED_BOARD) -> Path:
    installer = pkg_dir / "installer"
    installer.mkdir(parents=True, exist_ok=True)
    for name in kobra_setup.INSTALLER_FILES:
        p = installer / name
        p.write_text("#!/bin/sh\nexit 0\n")
        p.chmod(0o755)
    archive = pkg_dir / kobra_setup.UPDATE_ARCHIVE
    with tarfile.open(archive, "w:gz") as tf:
        info = tarfile.TarInfo("version.json")
        payload = json.dumps({"version": version, "board": board}).encode()
        info.size = len(payload)
        tf.addfile(info, io.BytesIO(payload))
    sha = hashlib.sha256(archive.read_bytes()).hexdigest()
    (pkg_dir / kobra_setup.UPDATE_CHECKSUM).write_text(f"{sha}  {kobra_setup.UPDATE_ARCHIVE}\n")
    (pkg_dir / "version.json").write_text(json.dumps({"version": version, "board": board}) + "\n")
    return pkg_dir


class SetupWizardHelpersTests(unittest.TestCase):
    def test_validate_host(self):
        for good in ("192.168.1.42", "10.0.0.5", "kobra.local", "printer-1", "::1"):
            self.assertTrue(kobra_setup.validate_host(good), good)
        for bad in ("", " ", "-option", "root@192.168.1.1", "http://192.168.1.1", "192.168.1.1;id"):
            self.assertFalse(kobra_setup.validate_host(bad), bad)

    def test_inspect_package_valid_and_errors(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            pkg_dir = make_fake_package(root / "pkg")
            info, err = kobra_setup.inspect_package(pkg_dir)
            self.assertIsNone(err)
            self.assertIsNotNone(info)
            assert info is not None
            self.assertEqual(info.version, "1.1.2")

            # Tampered checksum must fail.
            (pkg_dir / kobra_setup.UPDATE_CHECKSUM).write_text("0" * 64 + "  kobra-fw-update.tar.gz\n")
            info, err = kobra_setup.inspect_package(pkg_dir)
            self.assertIsNone(info)
            self.assertIn("SHA-256", err or "")

            # Unsupported board must fail.
            bad_board = make_fake_package(root / "bad_board", board="other-board")
            info, err = kobra_setup.inspect_package(bad_board)
            self.assertIsNone(info)
            self.assertIn("unsupported board", err or "")

    def test_write_usb_files_install_and_markers(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            pkg_dir = make_fake_package(root / "pkg")
            pkg, err = kobra_setup.inspect_package(pkg_dir)
            self.assertIsNone(err)
            usb = root / "usb"
            usb.mkdir()

            written = kobra_setup.write_usb_files(usb, "install", package=pkg)
            self.assertEqual(
                written,
                [kobra_setup.UPDATE_ARCHIVE, kobra_setup.UPDATE_CHECKSUM, "KOBRA_AUTO_UPDATE"],
            )
            self.assertEqual(
                kobra_setup.sha256_file(usb / kobra_setup.UPDATE_ARCHIVE),
                pkg.archive_sha256,
            )
            self.assertEqual((usb / "KOBRA_AUTO_UPDATE").read_bytes(), b"")

            kobra_setup.write_usb_files(usb, "recovery")
            self.assertTrue((usb / "KOBRA_RECOVERY_STOCK").is_file())
            kobra_setup.write_usb_files(usb, "uninstall")
            self.assertTrue((usb / "KOBRA_UNINSTALL").is_file())

    def test_detect_usb_mounts_filters_system_paths(self):
        with tempfile.TemporaryDirectory() as td:
            mounts = Path(td) / "mounts"
            mounts.write_text(
                "/dev/nvme0n1p2 / ext4 rw 0 0\n"
                "/dev/sda1 /run/media/max/KOBRA\\040USB vfat rw 0 0\n"
                "tmpfs /mnt/tmp tmpfs rw 0 0\n"
                "/dev/sdb1 /home/max/Downloads vfat rw 0 0\n"
            )
            with mock.patch.object(Path, "is_dir", return_value=True):
                found = kobra_setup.detect_usb_mounts(mounts)
            self.assertEqual(found, [(Path("/run/media/max/KOBRA USB"), "vfat")])
            self.assertEqual(kobra_setup.detect_usb_mounts(Path(td) / "missing"), [])

    def test_parse_probe_output(self):
        qualified = (
            f"kernel={kobra_setup.QUALIFIED_KERNEL}\n"
            "dsp=yes\n"
            f"app_sha={kobra_setup.QUALIFIED_STOCK_APP_SHA256}  /rom/app/app\n"
        )
        ok, hw_ok, detail = kobra_setup.parse_probe_output(qualified)
        self.assertTrue(ok)
        self.assertTrue(hw_ok)
        self.assertEqual(detail, kobra_setup.QUALIFIED_KERNEL)

        other = "kernel=5.15.0\ndsp=no\napp_sha=deadbeef  /rom/app/app\n"
        ok, hw_ok, detail = kobra_setup.parse_probe_output(other)
        self.assertTrue(ok)
        self.assertFalse(hw_ok)
        self.assertIn("5.15.0", detail)

    def test_is_inside_git_repo(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            repo = root / "repo"
            repo.mkdir()
            subprocess.run(["git", "init", "-q", str(repo)], check=True)
            self.assertTrue(kobra_setup.is_inside_git_repo(repo / "nested" / "backup"))
            self.assertFalse(kobra_setup.is_inside_git_repo(root / "outside-backup"))


class SetupWizardFlowTests(unittest.TestCase):
    def test_dry_run_guided_flow_ru_and_en(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            pkg_dir = make_fake_package(root / "pkg")
            pkg, err = kobra_setup.inspect_package(pkg_dir)
            self.assertIsNone(err)
            fake_key = root / "kobra_ed25519"
            fake_key.write_text("DUMMY")
            fake_key.with_name("kobra_ed25519.pub").write_text("ssh-ed25519 AAAA dummy\n")
            usb_dir = root / "usb"
            usb_dir.mkdir()
            backup_dir = root / "backups" / "emmc-test"

            # Handle optional USB auto-detect prompt cleanly by mocking no mounts.
            answers_no_mounts = iter(
                [
                    "192.168.1.42",
                    str(fake_key),
                    "y",
                    str(backup_dir),
                    "y",
                    "1",
                    str(usb_dir),
                    "y",
                    "y",
                    "",
                    "y",
                    "n",
                ]
            )
            lines: list[str] = []
            state = kobra_setup.WizardState(package=pkg)
            wizard = kobra_setup.Wizard(
                lang="ru",
                dry_run=True,
                state=state,
                input_fn=lambda _prompt: next(answers_no_mounts),
                out_fn=lines.append,
                color=False,
            )
            with mock.patch.object(kobra_setup, "detect_usb_mounts", return_value=[]):
                wizard.run_guided()

            output = "\n".join(lines)
            self.assertIn("DRY-RUN", output)
            self.assertIn("kobra-provision.sh", output)
            self.assertIn("kobra-boot once && reboot", output)
            self.assertTrue(state.provisioned)
            self.assertEqual(state.boot_mode, "stock")
            # Dry-run must not write any files to USB or backup dir.
            self.assertEqual(list(usb_dir.iterdir()), [])
            self.assertFalse(backup_dir.exists())

            # Quick render check for English overview menu.
            en_lines: list[str] = []
            en_wizard = kobra_setup.Wizard(
                lang="en",
                dry_run=True,
                state=kobra_setup.WizardState(package=pkg),
                input_fn=lambda _prompt: "q",
                out_fn=en_lines.append,
                color=False,
            )
            self.assertEqual(en_wizard.run_menu(), 0)
            self.assertIn("Run guided setup", "\n".join(en_lines))

    def test_provision_refuses_when_printer_is_printing(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            pkg_dir = make_fake_package(root / "pkg")
            pkg, _ = kobra_setup.inspect_package(pkg_dir)
            lines: list[str] = []
            wizard = kobra_setup.Wizard(
                lang="en",
                dry_run=False,
                state=kobra_setup.WizardState(
                    ip="192.168.1.42",
                    ssh_key=root / "key",
                    package=pkg,
                ),
                input_fn=lambda _prompt: "y",
                out_fn=lines.append,
                color=False,
            )
            with mock.patch.object(kobra_setup, "check_moonraker_idle", return_value=(False, "printing")):
                ok = wizard.step_provision()
            self.assertFalse(ok)
            self.assertIn("printing", "\n".join(lines))
            self.assertFalse(wizard.state.provisioned)


if __name__ == "__main__":
    unittest.main()
