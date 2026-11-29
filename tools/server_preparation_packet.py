"""One bounded, private server parcel; never populate the shared source cache."""
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile


MAX_BYTES = 128 * 1024**2
MAX_FILES = 2048
CONTROL_BYTES = {"request.tsv": 8192, "batch.tsv": 2 * 1024**2}
FREE_RESERVE = 2 * 1024**3
# At most 16 output owners, using the native artifact store's 64 MiB
# per-record limit. Allow room for commit temporaries and helper receipts.
OUTPUT_RESERVE = 2 * 1024**3
MIN_FREE_INODES = 8192
METADATA_RESERVE = 512 * 1024**2
INPUT = re.compile(
    r"(?:native-graphics-requests/[0-9a-f]{64}\.request|"
    r"native-direct/(?:[0-9a-f]{64}\.origin|[0-9a-f]{16}\.compute)|"
    r"originals/[0-9a-f]{64}\.source)\Z")
CONTROL = CONTROL_BYTES.keys()


def admit(directory):
    vfs = os.statvfs(directory)
    if vfs.f_bavail * vfs.f_frsize < FREE_RESERVE + OUTPUT_RESERVE + MAX_BYTES:
        raise RuntimeError("server offline packet lacks its free-data reserve")
    if vfs.f_files and vfs.f_favail < MIN_FREE_INODES + MAX_FILES:
        raise RuntimeError("server offline packet lacks its inode reserve")
    if subprocess.check_output(["stat", "-f", "-c", "%T", directory], text=True).strip() == "btrfs":
        usage = subprocess.check_output(["btrfs", "filesystem", "usage", "--raw", directory],
                                        env=os.environ | {"LC_ALL": "C"}, text=True)
        metadata = re.findall(r"^Metadata,[^:]+: Size:(\d+), Used:(\d+)", usage, re.MULTILINE)
        # Don't count unallocated or free data as immediately usable metadata.
        if not metadata or sum(int(size) - int(used) for size, used in metadata) < METADATA_RESERVE:
            raise RuntimeError("server offline packet lacks the 512 MiB Btrfs metadata reserve")


def extract(run):
    admit(run)
    stage = run / "selected"
    if stage.is_symlink():
        raise ValueError("offline packet stage is a symlink")
    if stage.exists():
        shutil.rmtree(stage)  # Only after prior parcel's published results.
    root = stage / "native-source"
    root.mkdir(parents=True, mode=0o700)
    seen = set()
    size = 0
    with tarfile.open(fileobj=sys.stdin.buffer, mode="r|", bufsize=65536) as archive:
        for entry in archive:
            name = entry.name
            if not entry.isreg() or name in seen or len(seen) == MAX_FILES:
                raise ValueError("duplicate, invalid or excess offline packet entry")
            if name not in CONTROL and not INPUT.fullmatch(name):
                raise ValueError("invalid offline packet path")
            size += entry.size
            if entry.size < 0 or size > MAX_BYTES or entry.size > CONTROL_BYTES.get(name, MAX_BYTES):
                raise ValueError("offline packet exceeds byte admission")
            seen.add(name)
            target = stage / name if name in CONTROL else root / name
            target.parent.mkdir(exist_ok=True)
            with archive.extractfile(entry) as incoming, target.open("xb") as output:
                shutil.copyfileobj(incoming, output, length=65536)
            if target.stat().st_size != entry.size:
                raise ValueError("incomplete selected shader packet")
    if not CONTROL <= seen:
        raise ValueError("offline packet lacks its request and batch")
    return stage


if __name__ == "__main__":
    if len(sys.argv) not in (2, 3) or (len(sys.argv) == 3 and sys.argv[2] != "--check"):
        raise SystemExit("usage: packet.py OWNED_RUN [--check]")
    run = Path(sys.argv[1]).resolve(strict=True)
    if len(sys.argv) == 3:
        admit(run)
        sys.exit(0)
    stage = extract(run)
    # Rust reopens the original checked input codecs and revalidates the exact
    # canonical identity for the captured device before starting each job.
    binary = run / "prepare-shaders"
    os.execv(binary, [str(binary), "--compile-selected", str(stage / "request.tsv"), str(stage / "batch.tsv")])
