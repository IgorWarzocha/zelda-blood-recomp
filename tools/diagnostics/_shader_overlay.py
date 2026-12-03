"""Mount a shader A/B override privately without mutating the source profile."""

import fcntl
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from .shader_records import fragment_artifact


REPO = Path(__file__).resolve().parents[2]
DIAGNOSTICS = (REPO / "build/diagnostics").resolve()
NATIVE_SOURCE = Path("shader-cache/native-source")

MOUNT = """
tags=$1
base=$2
trial=$3
artifact=$4
check=$5
shift 5
mount -t overlay overlay -o "lowerdir=$tags:$base,upperdir=$trial/upper,workdir=$trial/work" "$trial/profile"
cmp "$tags/$artifact" "$trial/profile/$artifact"
echo "Shader A/B overlay: $trial/profile (diagnostic only)" >&2
if [ "$check" = yes ]; then
    cd "$delta"
    find . -type f -exec sh -ec 'base=$1; shift; for file do cmp "$file" "$base/$file"; done' check "$trial/view" {} +
    exit 0
fi
export ZELDA_NATIVE_PRODUCTS_READ_ONLY=1
exec python3 tools/run-game.py "$@" --profile "$trial/profile"
"""

ROUTE_MOUNT = """
lower=$1
delta=$2
trial=$3
check=$4
shift 4
mount --make-rprivate /
mount -t tmpfs -o size=256m,nr_inodes=16384,mode=0700 tmpfs "$trial/scratch"
mkdir "$trial/scratch/upper" "$trial/scratch/work"
mkdir -m 1777 "$trial/scratch/x11"
mount --bind "$trial/scratch/x11" /tmp/.X11-unix
test "$(stat -c %u /tmp/.X11-unix)" = 0
mount -t overlay overlay -o "lowerdir=$delta:$lower,upperdir=$trial/scratch/upper,workdir=$trial/scratch/work,userxattr" "$trial/view"
test -d "$trial/view/native-source"
test -d "$trial/view/vulkan-pipelines"
printf 'Timed route cache: readonly %s + %s, private 256 MiB / 16384 inode upper\n' "$delta" "$lower"
if [ "$check" = yes ]; then
    exit 0
fi
export ZELDA_NATIVE_PRODUCTS_READ_ONLY=1
exec "$@" --mounted-route-cache "$trial/view"
"""


def route_cache(lower, delta, *, check):
    """Replay using an exact staged delta without copying or mutating the base."""
    lower, delta = lower.resolve(strict=True), delta.resolve(strict=True)
    if (not lower.is_dir() or delta == DIAGNOSTICS or not delta.is_relative_to(DIAGNOSTICS)
            or not delta.is_dir() or delta.is_relative_to(lower)):
        raise ValueError("route delta must be a private directory under build/diagnostics")
    if any(char in str(path) for path in (lower, delta) for char in ",:\\\n"):
        raise ValueError("unsupported overlay path characters")
    with (lower.parent / "native-profile.lock").open("rb") as lease:
        fcntl.flock(lease, fcntl.LOCK_SH | fcntl.LOCK_NB)
        with tempfile.TemporaryDirectory(prefix=".route-cache-", dir=delta.parent) as directory:
            trial = Path(directory)
            (trial / "scratch").mkdir()
            (trial / "view").mkdir()
            return subprocess.run(
                ["unshare", "-Ur", "-m", "/bin/sh", "-ec", ROUTE_MOUNT, "overlay",
                 lower, delta, trial, "yes" if check else "no", sys.executable, *sys.argv],
                cwd=REPO,
            ).returncode


def run(args):
    result = args.output.resolve(strict=True)
    if not result.is_relative_to(DIAGNOSTICS) or result == DIAGNOSTICS:
        raise ValueError("overlay must be under build/diagnostics")
    manifest = json.loads((result / "manifest.json").read_text())
    source = Path(manifest["native_source"]).resolve(strict=True)
    profile = source.parents[1]
    if source != profile / NATIVE_SOURCE:
        raise ValueError("manifest must use a shader-cache/native-source game profile")
    tags = result / "upper"
    if any(c in str(path) for path in (profile, result) for c in ",:\\\n"):
        raise ValueError("profile or result has unsupported overlay path characters")

    argv = args.run_args
    if argv[:1] == ["--"]:
        argv = argv[1:]
    if args.check == bool(argv) or "--" in argv or any(
        arg == "--profile" or arg.startswith("--profile=") for arg in argv
    ):
        raise ValueError("supply --check alone or explicit runner arguments after --, without --profile")

    # Lock the actual lower profile against game/preparation writes. The
    # diagnostic host acquires its own exclusive lock on the writable layer.
    fd = os.open(profile / "native-profile.lock", os.O_RDONLY | os.O_NOFOLLOW)
    try:
        fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
        tree = list(tags.rglob("*"))
        if tags.is_symlink() or any(p.is_symlink() for p in tree):
            raise ValueError("unexpected symlink in override tree")
        paths = set()
        seen = set()
        for record in manifest["records"]:
            canonical = record["key"]
            proof = (canonical, record["original_fingerprint"], record["fingerprint"])
            if proof in seen:
                continue
            seen.add(proof)
            _, _, _, baseline = fragment_artifact(source, canonical)
            _, _, _, candidate = fragment_artifact(tags / NATIVE_SOURCE, canonical)
            if (baseline, candidate) != proof[1:]:
                raise ValueError(f"{canonical}: overlay or baseline fingerprint changed")
            paths.add(NATIVE_SOURCE / "native-artifacts" / (canonical + ".spv-cache"))
        actual = {p.relative_to(tags) for p in tree if p.is_file()}
        if not paths or paths != actual:
            raise ValueError("override tree does not match the manifest")

        def invocation(trial, check):
            (trial / "profile").mkdir(mode=0o700)
            (trial / "work").mkdir(mode=0o700)
            (trial / "upper").mkdir(mode=0o700)
            (trial / "upper/native-profile.lock").touch(mode=0o600)
            return ["unshare", "-Ur", "-m", "/bin/sh", "-ec", MOUNT, "overlay",
                    str(tags), str(profile), str(trial), str(min(paths)), check, *argv]

        if args.check:
            with tempfile.TemporaryDirectory(prefix=".mount-check-", dir=result) as temp:
                subprocess.run(invocation(Path(temp), "yes"), cwd=REPO, check=True)
        else:
            trial = Path(tempfile.mkdtemp(prefix="trial-", dir=result))
            os.chdir(REPO)
            os.set_inheritable(fd, True)
            command = invocation(trial, "no")
            sys.stdout.flush()
            os.execvp(command[0], command)
    finally:
        os.close(fd)
