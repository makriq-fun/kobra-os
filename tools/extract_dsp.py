#!/usr/bin/env python3
"""Extract the Klipper MCU dictionary and command table from a Kobra 2 Pro
Trigorilla Spe A (3.1.5) dsp0 image.

Usage: ./extract_dsp.py /path/to/dsp0.bin [outdir]

The image is an Xtensa ELF.  The dictionary is a zlib-compressed JSON blob
referenced by Klipper's identify handler; the command table is an array of
12-byte entries in .text.  Addresses below are specific to factory 3.1.5.
"""
import json, re, struct, subprocess, sys, zlib, os

DICT_PTR_REF = 0x32008dd0   # pointer to command_identify_data
DICT_SIZE_REF = 0x32008dc8  # pointer to uint32 size
TABLE = 0x32003430         # struct command_encoder[66]
TABLE_COUNT_PTR = 0x32003748

def sections(path):
    out = subprocess.check_output(["readelf", "-SW", path], text=True)
    secs = []
    for line in out.splitlines():
        m = re.match(r"\s*\[\s*\d+\]\s+(\S+)\s+(\S+)\s+([0-9a-f]+)\s+([0-9a-f]+)\s+([0-9a-f]+)", line)
        if m:
            name, typ, addr, off, size = m.groups()
            secs.append((name, int(addr, 16), int(off, 16), int(size, 16)))
    return secs

def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    path = sys.argv[1]
    outdir = sys.argv[2] if len(sys.argv) > 2 else "."
    os.makedirs(outdir, exist_ok=True)
    data = open(path, "rb").read()
    secs = sections(path)
    def va2off(va):
        for _, addr, off, size in secs:
            if addr <= va < addr + size:
                return off + (va - addr)
        raise ValueError(hex(va))
    def u32(va):
        return struct.unpack_from("<I", data, va2off(va))[0]
    size = u32(u32(DICT_SIZE_REF))
    blob = data[va2off(u32(DICT_PTR_REF)):][:size]
    d = zlib.decompressobj()
    raw = d.decompress(blob) + d.flush()
    j = json.loads(raw)
    open(os.path.join(outdir, "dsp_dictionary.json"), "wb").write(raw)
    open(os.path.join(outdir, "dsp_dictionary.zlib"), "wb").write(blob)
    sig_by_id = {cid: sig for sig, cid in j["commands"].items()}
    cnt = data[va2off(TABLE_COUNT_PTR)]
    lines = [f"dictionary version: {j.get('version')}",
             f"MCU: {j['config'].get('MCU')}  CLOCK_FREQ: {j['config'].get('CLOCK_FREQ')}",
             f"commands: {len(j['commands'])} responses: {len(j['responses'])}",
             f"table entries: {cnt}", "",
             "id  nargs  handler     signature"]
    for i in range(cnt):
        b = data[va2off(TABLE + i * 12):][:12]
        fid, nargs, f2, desc, handler = struct.unpack("<BBHII", b)
        sig = sig_by_id.get(i, "<unused>")
        lines.append(f"{i:3d} {nargs:5d}  0x{handler:08x} {sig}")
    open(os.path.join(outdir, "command_table.txt"), "w").write("\n".join(lines) + "\n")
    print("\n".join(lines[:12]))
    print(f"wrote {outdir}/dsp_dictionary.json, dsp_dictionary.zlib, command_table.txt")

if __name__ == "__main__":
    main()
