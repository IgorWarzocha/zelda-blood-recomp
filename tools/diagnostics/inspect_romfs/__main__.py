"""List, inspect, or extract selected Zelda assets from a prepared RomFS."""

import argparse
from fnmatch import fnmatchcase
import json
from pathlib import Path
import struct
import sys

from .._bfres import EXTERNAL_STRINGS, external_strings, inspect_bfres
from .._romfs import RomFS, sarc_members


def _match(romfs, patterns):
    paths = sorted(path for path in romfs.paths()
                   if any(fnmatchcase(path, pattern) for pattern in patterns))
    if not paths:
        raise ValueError(f"no RomFS paths matched: {', '.join(patterns)}")
    return paths


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--index", type=Path, required=True, help="prepared RomFS index.json")
    parser.add_argument("--image", type=Path, help="defaults to romfs.bin beside the index")
    commands = parser.add_subparsers(dest="command", required=True)
    listing = commands.add_parser("list", help="list paths matching shell-style globs")
    listing.add_argument("pattern", nargs="*", default=["*"])
    model = commands.add_parser("model", help="show BFRES model, shape and material declarations as JSON")
    model.add_argument("pattern", nargs="+", help="exact indexed paths or quoted globs")
    sarc = commands.add_parser("sarc", help="show SARC member names and sizes as JSON")
    sarc.add_argument("path", help="exact indexed path")
    extract = commands.add_parser("extract", help="write one asset or SARC member to stdout")
    extract.add_argument("path", help="exact indexed path")
    mode = extract.add_mutually_exclusive_group()
    mode.add_argument("--member", help="exact SARC member name")
    mode.add_argument("--raw", action="store_true", help="do not decompress the asset")
    args = parser.parse_args()

    try:
        with RomFS(args.index, args.image) as romfs:
            if args.command == "list":
                print(*_match(romfs, args.pattern), sep="\n")
            elif args.command == "model":
                paths = _match(romfs, args.pattern)
                strings = external_strings(romfs.read(EXTERNAL_STRINGS))
                models = {}
                for path in paths:
                    try:
                        models[path] = inspect_bfres(romfs.read(path), strings)
                    except (ValueError, IndexError, struct.error) as exc:
                        raise ValueError(f"{path}: {exc}") from exc
                print(json.dumps(models, indent=2))
            elif args.command == "sarc":
                members = [
                    {"name": name, "size": len(data)}
                    for name, data in sarc_members(romfs.read(args.path))
                ]
                print(json.dumps(members, indent=2))
            else:
                data = romfs.read_raw(args.path) if args.raw else romfs.read(args.path)
                if args.member is not None:
                    members = [item for name, item in sarc_members(data) if name == args.member]
                    if len(members) != 1:
                        raise ValueError(f"{args.path}: expected one SARC member named {args.member!r}")
                    data = members[0]
                sys.stdout.buffer.write(data)
    except (OSError, ValueError, KeyError, struct.error) as exc:
        parser.exit(1, f"{parser.prog}: {exc}\n")


if __name__ == "__main__":
    main()
