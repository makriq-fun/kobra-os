#!/usr/bin/env python3
"""Exercise capture/verification against disposable images and a fake SSH peer."""

import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
import uuid
import zlib

import emmc


SECTOR = 512
PART_SECTORS = 8192
FIRST = 2048
LAST = FIRST + len(emmc.LAYOUT) * PART_SECTORS + 33

FAKE_SSH = r'''#!/usr/bin/env python3
import os
from pathlib import Path
import re
import shutil
import sys
src = Path(os.environ["KOBRA_FIXTURE"])
script = sys.stdin.read()
if "boot_id" in script:
    print("a2aff87f-55e7-4794-adff-ba92ce09efa6")
    print((src / "sizes").read_text(), end="")
elif "/holders/" in script:
    sys.exit(1 if os.environ.get("KOBRA_MOUNTED") else 0)
elif 'cat "$p/start"' in script:
    print((src / "partitions.txt").read_text(), end="")
elif "exec dd" in script:
    device = re.search(r"if=/dev/(\w+)", script)[1]
    with (src / (device + ".img")).open("rb") as stream:
        if os.environ.get("KOBRA_SHORT") and device == "mmcblk0boot1":
            sys.stdout.buffer.write(stream.read(4))
        else:
            shutil.copyfileobj(stream, sys.stdout.buffer)
elif "extcsd read" in script:
    sys.exit(44)
elif "dmesg" in script:
    print("synthetic state")
else:
    sys.exit(99)
'''


def partition_sectors(name):
    return 504 if name in ("env", "env-redund") else PART_SECTORS


def gpt_fixture():
    entries = bytearray(SECTOR * 32)
    for index, name in enumerate(emmc.LAYOUT):
        start = FIRST + index * PART_SECTORS
        offset = 128 * index
        struct.pack_into("<16s16sQQQ", entries, offset, uuid.uuid4().bytes_le,
                         uuid.uuid4().bytes_le, start, start + partition_sectors(name) - 1, 0)
        encoded = name.encode("utf-16le")
        entries[offset + 56:offset + 56 + len(encoded)] = encoded
    guid = uuid.uuid4().bytes_le

    def header(lba, other, array):
        data = bytearray(SECTOR)
        struct.pack_into("<8s4I4Q16sQ3I", data, 0, b"EFI PART", 0x10000, 92, 0, 0,
                         lba, other, 34, LAST - 33, guid, array, 128, 128, zlib.crc32(entries))
        struct.pack_into("<I", data, 16, zlib.crc32(data[:92]))
        return data

    mbr = bytearray(SECTOR)
    mbr[450] = 0xee
    struct.pack_into("<II", mbr, 454, 1, LAST)
    mbr[510:512] = b"\x55\xaa"
    return mbr + header(1, LAST, 2) + entries, entries + header(LAST, 1, LAST - 32)


def boot_fixture(marker, where, crc_offset, length_offset):
    data = bytearray(SECTOR)
    data[where:where + len(marker)] = marker
    struct.pack_into("<I", data, length_offset, SECTOR)
    crc = (0x5F0A6C39 + sum(word for (word,) in struct.iter_unpack("<I", data))) & 0xFFFFFFFF
    struct.pack_into("<I", data, crc_offset, crc)
    return data


class EmmcTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.work = Path(temp.name)
        self.output = self.work / "bundle"
        self.env = os.environ | {"PATH": f"{self.work}:{os.environ['PATH']}",
                                 "KOBRA_FIXTURE": str(self.work)}
        fake = self.work / "ssh"
        fake.write_text(f"#!{sys.executable}\n" + FAKE_SSH.split("\n", 1)[1])
        fake.chmod(0o700)

    def fixture(self):
        (self.work / "sizes").write_text(f"512\n{LAST + 1}\n8\n8\n")
        for dev in emmc.DEVICES[1:]:
            (self.work / f"{dev}.img").write_bytes(bytes(4096))
        ext = self.work / "ext"
        with ext.open("wb") as stream:
            stream.truncate(PART_SECTORS * SECTOR)
        subprocess.run(["mkfs.ext4", "-Fq", str(ext)], check=True)
        squash = self.work / "squash"
        tree = self.work / "tree"
        tree.mkdir()
        (tree / "sentinel").write_bytes(b"fixture data\n")
        mksquashfs = Path(shutil.which("unsquashfs")).with_name("mksquashfs")
        subprocess.run([mksquashfs, tree, squash, "-processors", "1", "-quiet", "-no-progress"], check=True)
        prefix, suffix = gpt_fixture()
        with (self.work / "mmcblk0.img").open("wb") as disk, (self.work / "partitions.txt").open("w") as parts:
            disk.write(prefix)
            disk.seek(0x6000)
            disk.write(boot_fixture(b"eGON.BT0", 4, 12, 16))
            disk.write(boot_fixture(b"sunxi-package", 0, 20, 36))
            for index, name in enumerate(emmc.LAYOUT):
                start = FIRST + index * PART_SECTORS
                parts.write(f"mmcblk0p{index + 1} {start} {partition_sectors(name)}\n")
                disk.seek(start * SECTOR)
                if name.startswith("boot") and name != "boot-resource":
                    disk.write(b"ANDROID!")
                elif name.startswith("dsp"):
                    disk.write(b"\x7fELF\x01\x01")
                elif name.startswith("rootfs") and name != "rootfs_data":
                    disk.write(squash.read_bytes())
                elif name in ("rootfs_data", "user", "UDISK"):
                    disk.write(ext.read_bytes())
                elif name == "env":
                    data = b"bootcmd=fixture\0\0".ljust(emmc.ENV_BYTES - 5, b"\0")
                    disk.write(struct.pack("<IB", zlib.crc32(data), 7) + data)
            disk.seek((LAST - 32) * SECTOR)
            disk.write(suffix)

    def invoke(self, *args, **env):
        return subprocess.run([sys.executable, emmc.__file__, *args], env=self.env | env,
                              capture_output=True, text=True)

    def test_capture_verify_and_corruption(self):
        self.fixture()
        run = self.invoke("capture", "fixture", str(self.output), "--offline")
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual((self.output / "env.txt").read_text(), "bootcmd=fixture\n")
        self.assertEqual((self.output / "mmcblk0boot1.img").stat().st_size, 4096)
        run = self.invoke("verify", str(self.output))
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        report = json.loads(run.stdout)
        self.assertTrue(report["backup_gpt_ok"])
        self.assertTrue(report["partition_checks"]["UDISK"]["read_check"])
        self.assertTrue(report["boot_areas"]["mmcblk0boot0"]["all_zero"])
        self.assertEqual(report["ext_csd"], "unavailable")
        self.assertEqual(report["source_mode"], "offline-operator-attested")

        # Keep the new transport hash to exercise the independent GPT checks.
        path = self.output / "mmcblk0.img"
        with path.open("r+b") as stream:
            stream.seek(LAST * SECTOR + 16)
            stream.write(b"\0\0\0\0")
        run = self.invoke("verify", str(self.output), "--structure-only")
        self.assertEqual(run.returncode, 1, run.stdout + run.stderr)
        self.assertIn("SHA-256 mismatch", run.stderr)
        manifest_path = self.output / "manifest.json"
        manifest = json.loads(manifest_path.read_text())
        manifest["files"][path.name]["sha256"] = emmc.digest(path)
        manifest_path.write_text(json.dumps(manifest))
        run = self.invoke("verify", str(self.output), "--structure-only")
        self.assertEqual(run.returncode, 2, run.stdout + run.stderr)
        self.assertFalse(json.loads(run.stdout)["backup_gpt_ok"])

    def test_incomplete_stream_has_no_manifest(self):
        self.fixture()
        run = self.invoke("capture", "fixture", str(self.output), KOBRA_SHORT="1")
        self.assertEqual(run.returncode, 1)
        self.assertIn("unexpected byte count", run.stderr)
        self.assertFalse((self.output / "manifest.json").exists())

    def test_offline_gate_rejects_mounted_source(self):
        run = self.invoke("capture", "fixture", str(self.output), "--offline", KOBRA_MOUNTED="1")
        self.assertEqual(run.returncode, 1)
        self.assertFalse((self.output / "mmcblk0.img").exists())


if __name__ == "__main__":
    unittest.main()
