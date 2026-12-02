#!/usr/bin/env python3
"""Read a Kobra 2 Pro eMMC over SSH and inspect the resulting local images."""

import argparse
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import uuid
import zlib

DEVICES = ("mmcblk0", "mmcblk0boot0", "mmcblk0boot1")
CHUNK = 4 * 1024 * 1024
ENV_BYTES = 0x20000
LAYOUT = (
    "boot-resource", "env", "env-redund", "bootA", "rootfsA", "dsp0A",
    "bootB", "rootfsB", "dsp0B", "rootfs_data", "user", "private", "UDISK",
)
GEOMETRY = """
set -eu
cat /proc/sys/kernel/random/boot_id
cat /sys/class/block/mmcblk0/queue/logical_block_size
for name in mmcblk0 mmcblk0boot0 mmcblk0boot1; do
    test -b /dev/"$name"
    cat /sys/class/block/"$name"/size
done
"""
PARTITIONS = """
set -eu
for p in /sys/class/block/mmcblk0p*; do
    [ -e "$p/partition" ] || continue
    printf '%s %s %s\n' "${p##*/}" "$(cat "$p/start")" "$(cat "$p/size")"
done
"""
STABLE_SOURCE = """
set -eu
# Require a standalone maintenance boot, with no eMMC mounts or swap.
if [ -e /proc/swaps ]; then [ "$(wc -l </proc/swaps)" -eq 1 ]; fi
for name in mmcblk0 mmcblk0boot0 mmcblk0boot1; do
    [ "$(cat /sys/class/block/"$name"/ro)" = 1 ]
done
for p in /sys/class/block/mmcblk0 /sys/class/block/mmcblk0p* /sys/class/block/mmcblk0boot*; do
    [ -r "$p/dev" ] || continue
    id=$(cat "$p/dev")
    awk -v id="$id" '$3 == id { found=1 } END { exit found }' /proc/self/mountinfo
    for holder in "$p"/holders/*; do [ ! -e "$holder" ]; done
done
"""
STATE = """
for f in /proc/cmdline /proc/uptime /proc/self/mountinfo /proc/swaps /proc/partitions /proc/net/dev \
    /proc/filesystems /proc/meminfo /proc/mdstat /etc/os-release /etc/fw_env.config \
    /sys/class/block/mmcblk0/device/cid /sys/class/block/mmcblk0/device/csd \
    /sys/class/block/mmcblk0/device/name /sys/class/block/mmcblk0boot0/force_ro \
    /sys/class/block/mmcblk0boot1/force_ro; do
    printf '\n--- %s ---\n' "$f"
    [ ! -r "$f" ] || cat "$f"
done
printf '\n--- uname ---\n'; uname -a
printf '\n--- processes ---\n'; ps
printf '\n--- kernel log ---\n'; dmesg || printf 'Unavailable\n'
"""
EXT_CSD = """
set -eu
for f in /sys/kernel/debug/mmc*/mmc*:*/ext_csd; do
    [ -r "$f" ] || continue
    [ "${f%/ext_csd}" = "/sys/kernel/debug/mmc0/$(basename "$(readlink /sys/class/block/mmcblk0/device)")" ] || continue
    exec cat "$f"
done
command -v mmc >/dev/null 2>&1 || exit 44
exec mmc extcsd read /dev/mmcblk0
"""


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def write_json(path, data):
    with path.open("x") as stream:
        json.dump(data, stream, indent=2)
        stream.write("\n")
        stream.flush()
        os.fsync(stream.fileno())


def sync_directory(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def ssh_command(args):
    command = ["ssh", "-T", "-oBatchMode=yes", "-oStrictHostKeyChecking=yes",
               "-oServerAliveInterval=15", "-oServerAliveCountMax=3", "-oConnectTimeout=10"]
    if args.ssh_config:
        command += ["-F", str(args.ssh_config)]
    return command + ["--", args.host, "sh -s"]


def capture(args):
    destination = args.output.resolve()
    require(not destination.exists(), "Use a fresh destination directory")
    workspace = Path(__file__).resolve().parents[1]
    require(not destination.is_relative_to(workspace), "Destination must be outside this workspace")
    require(subprocess.run(["git", "-C", str(destination.parent), "rev-parse", "--git-dir"],
                           capture_output=True).returncode != 0, "Destination is inside a Git repository")
    destination.mkdir(mode=0o700)
    command = ssh_command(args)
    with (destination / "ssh.stderr").open("xb", buffering=0) as errors:
        def remote(script, check=True):
            return subprocess.run(command, input=script.encode(), stdout=subprocess.PIPE,
                                  stderr=errors, check=check)

        if args.offline:
            remote(STABLE_SOURCE)

        geometry = remote(GEOMETRY).stdout.decode().splitlines()
        boot_id, sector, *counts = geometry
        uuid.UUID(boot_id)
        sector = int(sector)
        require(sector in (512, 4096) and len(counts) == len(DEVICES), "Invalid block geometry")
        sizes = dict(zip(DEVICES, (512 * int(count) for count in counts), strict=True))
        require(all(size > 0 and size % sector == 0 for size in sizes.values()), "Invalid block size")
        require(shutil.disk_usage(destination).free >= sum(sizes.values()) + 16 * 1024**2,
                "Insufficient local disk space")
        partitions = remote(PARTITIONS).stdout
        (destination / "partitions.txt").write_bytes(partitions)
        (destination / "state.before.txt").write_bytes(remote(STATE).stdout)
        ext_csd = remote(EXT_CSD, check=False)
        ext_data = ext_csd.stdout.strip()
        if ext_csd.returncode == 0 and ext_data:
            ext_format = "hex" if re.fullmatch(rb"[0-9a-fA-F]{1024}", ext_data) else "decoded"
            (destination / "ext_csd.txt").write_bytes(ext_csd.stdout)
        else:
            ext_format = "unavailable"
            require(ext_csd.returncode != 255, "SSH failed during EXT_CSD acquisition")
        for device, expected in sizes.items():
            print(f"Reading {device} ({expected} bytes)", file=sys.stderr, flush=True)
            with (destination / f"{device}.img").open("xb") as image:
                subprocess.run(command, input=f"exec dd if=/dev/{device} bs=1048576\n".encode(),
                               stdout=image, stderr=errors, check=True)
                require(image.tell() == expected, f"{device}: unexpected byte count")
                image.flush()
                os.fsync(image.fileno())
        require(geometry == remote(GEOMETRY).stdout.decode().splitlines()
                and partitions == remote(PARTITIONS).stdout, "Boot ID, geometry or partition map changed")
        (destination / "state.after.txt").write_bytes(remote(STATE).stdout)
        if args.offline:
            remote(STABLE_SOURCE)
        require(geometry == remote(GEOMETRY).stdout.decode().splitlines(),
                "Boot ID or geometry changed while collecting final state")

    save_metadata(destination, sector, sizes["mmcblk0"])
    for path in destination.iterdir():
        with path.open("rb") as stream:
            os.fsync(stream.fileno())
    manifest = {
        "version": 1,
        "captured_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "source_mode": "offline-operator-attested" if args.offline else "live-nonatomic",
        "sector_bytes": sector, "device_bytes": sizes, "ext_csd": ext_format,
        "files": {p.name: {"bytes": p.stat().st_size, "sha256": digest(p)}
                  for p in sorted(destination.iterdir())},
    }
    sync_directory(destination)
    write_json(destination / ".manifest.partial", manifest)
    (destination / ".manifest.partial").rename(destination / "manifest.json")
    sync_directory(destination)
    sync_directory(destination.parent)
    print(destination)


def read_at(stream, offset, size):
    stream.seek(offset)
    data = stream.read(size)
    require(len(data) == size, "Unexpected end of image")
    return data


def gpt_header(stream, sector, lba, last_lba):
    header = read_at(stream, sector * lba, sector)
    (magic, revision, size, crc, reserved, current, other, first, last,
     guid, entries, count, entry_size, entries_crc) = struct.unpack_from("<8s4I4Q16sQ3I", header)
    require(magic == b"EFI PART" and revision == 0x10000 and 92 <= size <= sector, "Invalid GPT header")
    require(zlib.crc32(header[:16] + bytes(4) + header[20:size]) == crc, "GPT header CRC mismatch")
    require(current == lba and other == (last_lba if lba == 1 else 1)
            and 1 < first <= last < last_lba, "Invalid GPT LBA range")
    require(0 < count <= 16384 and 128 <= entry_size <= 4096 and entry_size % 128 == 0,
            "Unsupported GPT array size")
    end = entries + (count * entry_size + sector - 1) // sector
    require(2 <= entries < end and (end <= first if lba == 1 else last < entries and end <= lba),
            "GPT entries overlap usable area or header")
    array = read_at(stream, entries * sector, count * entry_size)
    require(zlib.crc32(array) == entries_crc, "GPT entries CRC mismatch")
    return (first, last, guid, count, entry_size, array), reserved


def table(stream, sector, total):
    mbr = read_at(stream, 0, 512)
    last_lba = total // sector - 1
    warnings = []
    require(mbr[510:512] == b"\x55\xaa", "Invalid MBR signature")
    protective = [i for i in range(446, 510, 16) if mbr[i + 4] == 0xEE]
    if len(protective) != 1 or struct.unpack_from("<II", mbr, protective[0] + 8) != (1, min(last_lba, 0xffffffff)):
        warnings.append("Protective MBR does not match standard GPT geometry")
    valid = {}
    for label, lba in (("primary", 1), ("backup", last_lba)):
        try:
            valid[label], reserved = gpt_header(stream, sector, lba, last_lba)
            if reserved:
                warnings.append(f"{label} GPT reserved field is {reserved}")
        except ValueError as error:
            warnings.append(f"{label} GPT: {error}")
    require(valid, "; ".join(warnings))
    copies_agree = len(valid) == 2 and valid["primary"] == valid["backup"]
    if len(valid) == 2 and not copies_agree:
        warnings.append("Primary and backup GPT disagree")
    first, last, guid, count, size, array = valid.get("primary", valid.get("backup"))
    parts = []
    for index in range(count):
        entry = array[index * size:(index + 1) * size]
        if entry[:16] == bytes(16):
            continue
        start, stop = struct.unpack_from("<QQ", entry, 32)
        name = entry[56:128].decode("utf-16le").split("\0", 1)[0]
        require(first <= start <= stop <= last, f"Invalid partition range for {name}")
        parts.append({"index": index + 1, "name": name, "first": start, "last": stop})
    sorted_parts = sorted(parts, key=lambda part: part["first"])
    require(all(a["last"] < b["first"] for a, b in zip(sorted_parts, sorted_parts[1:])),
            "GPT partitions overlap")
    return {"disk_guid": str(uuid.UUID(bytes_le=guid)), "primary_gpt_ok": "primary" in valid,
            "backup_gpt_ok": "backup" in valid, "gpt_copies_agree": copies_agree,
            "warnings": warnings, "partitions": parts}


def save_metadata(directory, sector, total):
    with (directory / "mmcblk0.img").open("rb") as stream:
        try:
            gpt = table(stream, sector, total)
        except ValueError as error:
            write_json(directory / "gpt.json", {"error": str(error)})
            return
        write_json(directory / "gpt.json", gpt)
        if tuple(part["name"] for part in gpt["partitions"]) != LAYOUT:
            return
        for part in gpt["partitions"]:
            name = part["name"]
            if name in ("env", "env-redund"):
                size = (part["last"] - part["first"] + 1) * sector
                if size > 1024**2:
                    continue
                data = read_at(stream, part["first"] * sector, size)
                (directory / f"{name}.img").write_bytes(data)
                payload = data[:ENV_BYTES]
                if len(payload) == ENV_BYTES and env_info(payload)["crc_ok"]:
                    end = payload.find(b"\0\0", 5)
                    if end != -1:
                        (directory / f"{name}.txt").write_bytes(payload[5:end].replace(b"\0", b"\n") + b"\n")


def boot_signatures(data):
    markers = {b"eGON.BT0": 4, b"TOC0.GLH": 4, b"sunxi-package": 0}
    return {marker.decode(): [offset - skip for offset in range(skip, len(data), 512)
                              if data.startswith(marker, offset)]
            for marker, skip in markers.items()}


def boot_checks(data):
    signatures = boot_signatures(data)
    checks = {}
    for kind, crc_offset, length_offset in (("eGON.BT0", 12, 16), ("sunxi-package", 20, 36)):
        checks[kind] = []
        for offset in signatures[kind]:
            valid = False
            length = 0
            if offset + length_offset + 4 <= len(data):
                length = struct.unpack_from("<I", data, offset + length_offset)[0]
                stored = struct.unpack_from("<I", data, offset + crc_offset)[0]
                if length_offset + 4 <= length <= len(data) - offset and length % 4 == 0:
                    words = struct.iter_unpack("<I", memoryview(data)[offset:offset + length])
                    valid = (sum(word for (word,) in words) - stored + 0x5F0A6C39) & 0xFFFFFFFF == stored
            checks[kind].append({"offset": offset, "length": length, "checksum_ok": valid})
    return {"signatures": signatures, "checksums": checks}


def env_info(data):
    crc = struct.unpack_from("<I", data)[0]
    valid = crc == zlib.crc32(data[5:])
    return {"crc_ok": valid, "flag": data[4],
            "nul_terminated": b"\0\0" in data[5:]}


def inspect_fs(stream, offset, size, kind, scratch):
    # Extract a bounded disposable partition copy without root or loop devices.
    with tempfile.TemporaryDirectory(prefix="kobra-fs-", dir=scratch) as work:
        part = Path(work) / "partition.img"
        stream.seek(offset)
        with part.open("wb") as target:
            remaining = size
            while remaining:
                data = stream.read(min(CHUNK, remaining))
                require(data, "Unexpected end of partition")
                if data.count(0) == len(data):
                    target.seek(len(data), os.SEEK_CUR)
                else:
                    target.write(data)
                remaining -= len(data)
            target.truncate(size)
        if kind == "ext4":
            return subprocess.run(["e2fsck", "-fn", str(part)], stdout=sys.stderr).returncode == 0
        # The pseudo file stream reads file contents without creating special nodes.
        return subprocess.run(["unsquashfs", "-strict-errors", "-pf", "-", str(part)],
                              stdout=subprocess.DEVNULL).returncode == 0


def verify(args):
    source = args.directory
    manifest = json.loads((source / "manifest.json").read_text())
    require(manifest["version"] == 1, "Unknown manifest version")
    sizes = manifest["device_bytes"]
    sector = manifest["sector_bytes"]
    require(sector in (512, 4096) and set(sizes) == set(DEVICES)
            and all(size > 0 and size % sector == 0 for size in sizes.values()), "Invalid manifest geometry")
    files = manifest["files"]
    require(all(files[f"{dev}.img"]["bytes"] == sizes[dev] for dev in DEVICES),
            "Image sizes disagree with device geometry")
    for name, metadata in files.items():
        path = source / name
        require(Path(name).name == name and not path.is_symlink() and path.is_file(), "Invalid bundle file")
        require(path.stat().st_size == metadata["bytes"] and digest(path) == metadata["sha256"],
                f"Size or SHA-256 mismatch: {name}")

    result = {"source_mode": manifest["source_mode"], "ext_csd": manifest["ext_csd"],
              "filesystem_checks_requested": not args.structure_only}
    result["boot_areas"] = {}
    for dev in DEVICES[1:]:
        require(sizes[dev] <= 64 * 1024**2, f"{dev}: unexpected hardware boot area size")
        data = (source / f"{dev}.img").read_bytes()
        result["boot_areas"][dev] = {"all_zero": not any(data), **boot_checks(data)}
    with (source / "mmcblk0.img").open("rb") as stream:
        result.update(table(stream, sector, sizes["mmcblk0"]))
        parts = result["partitions"]
        require(tuple(p["name"] for p in parts) == LAYOUT, "Unexpected Kobra partition layout")
        require([p["index"] for p in parts] == list(range(1, len(LAYOUT) + 1)),
                "Unexpected Kobra partition numbering")
        expected_map = {f"mmcblk0p{p['index']}": (
            p["first"] * sector // 512, (p["last"] - p["first"] + 1) * sector // 512
        ) for p in parts}
        observed_map = {name: (int(start), int(size)) for name, start, size in
                        (line.split() for line in (source / "partitions.txt").read_text().splitlines())}
        require(observed_map == expected_map, "Kernel partition map disagrees with GPT")
        prefix_size = parts[0]["first"] * sector
        require(prefix_size <= 64 * 1024**2, "Unexpected size of the Kobra boot prefix")
        result["user_area_boot"] = boot_checks(read_at(stream, 0, prefix_size))
        result["u_boot_env"] = {}
        result["partition_checks"] = {}
        for part in parts:
            name = part["name"]
            offset = part["first"] * sector
            size = (part["last"] - part["first"] + 1) * sector
            head = read_at(stream, offset, min(size, 4096))
            if name in ("env", "env-redund"):
                require(size >= ENV_BYTES, f"{name}: partition smaller than configured environment")
                result["u_boot_env"][name] = env_info(read_at(stream, offset, ENV_BYTES))
            elif name in ("bootA", "bootB"):
                result["partition_checks"][name] = head.startswith(b"ANDROID!")
            elif name in ("dsp0A", "dsp0B"):
                result["partition_checks"][name] = head.startswith(b"\x7fELF\x01\x01")
            elif name in ("rootfsA", "rootfsB", "rootfs_data", "user", "UDISK"):
                kind = "squashfs" if name.startswith(("rootfsA", "rootfsB")) else "ext4"
                magic_ok = head[:4] == b"hsqs" if kind == "squashfs" else head[1080:1082] == b"\x53\xef"
                result["partition_checks"][name] = {
                    "type": kind, "signature": magic_ok,
                    "read_check": (inspect_fs(stream, offset, size, kind, args.scratch)
                                   if magic_ok and not args.structure_only else None),
                }

    print(json.dumps(result, indent=2))
    clean_env = any(env["crc_ok"] and env["nul_terminated"] for env in result["u_boot_env"].values())
    boot_found = any(entry["checksum_ok"]
                     for area in [result["user_area_boot"], *result["boot_areas"].values()]
                     for entry in area["checksums"]["eGON.BT0"])
    package_found = any(entry["checksum_ok"] for entry in result["user_area_boot"]["checksums"]["sunxi-package"])
    checks_ok = all(check if isinstance(check, bool) else
                    check["signature"] and check["read_check"] is not False
                    for check in result["partition_checks"].values())
    return 0 if result["gpt_copies_agree"] and clean_env and boot_found and package_found and checks_ok else 2


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    backup = commands.add_parser("capture")
    backup.add_argument("host", help="SSH alias or user@host with a verified host key")
    backup.add_argument("output", type=Path)
    backup.add_argument("--ssh-config", type=Path)
    backup.add_argument("--offline", action="store_true", help="Attest a standalone boot with no eMMC writers")
    check = commands.add_parser("verify")
    check.add_argument("directory", type=Path)
    check.add_argument("--scratch", type=Path, help="Local scratch with space for the largest partition")
    check.add_argument("--structure-only", action="store_true", help="Skip filesystem reading and e2fsck")
    args = parser.parse_args()
    os.umask(0o077)
    try:
        return capture(args) if args.action == "capture" else verify(args)
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        print(f"emmc: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
