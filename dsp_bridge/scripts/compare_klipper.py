#!/usr/bin/env python3
"""Compare factory dictionary signatures against literal upstream MCU declarations."""

import argparse
import json
from pathlib import Path
import re
import subprocess
import zlib

DECL = re.compile(r'\bDECL_COMMAND(?:_FLAGS)?\s*\([^"()]*((?:"[^"\\]*(?:\\.[^"\\]*)*"\s*)+)\s*\)')
LITERAL = re.compile(r'"([^"\\]*(?:\\.[^"\\]*)*)"')


def formats(checkout):
    declarations = {}
    for path in sorted((checkout / "src").rglob("*.c")):
        for match in DECL.finditer(path.read_text()):
            fmt = "".join(LITERAL.findall(match[1]))
            name = fmt.split()[0]
            declarations.setdefault(name, set()).add(fmt)
    return declarations


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("checkout", type=Path)
    parser.add_argument("dictionary", type=Path)
    args = parser.parse_args()
    dictionary = json.loads(zlib.decompress(args.dictionary.read_bytes()))
    factory = {fmt.split()[0]: fmt for fmt in dictionary["commands"]}
    upstream = formats(args.checkout)
    revision = subprocess.check_output(
        ["git", "-C", str(args.checkout), "rev-parse", "HEAD"], text=True
    ).strip()
    common = set(factory) & set(upstream)
    changed = {name: {"factory": factory[name], "upstream": sorted(upstream[name])}
               for name in sorted(common) if factory[name] not in upstream[name]}
    print(json.dumps({
        "revision": revision,
        "factory": len(factory),
        "upstream_literal": len(upstream),
        "common": len(common),
        "changed": changed,
        "only_factory": sorted(set(factory) - set(upstream)),
        "only_upstream": sorted(set(upstream) - set(factory)),
    }, indent=2))


if __name__ == "__main__":
    main()
