"""Verified producers bind exact compiled sources, not unrelated controller edits."""
import hashlib
import json
from pathlib import PurePosixPath
import re
import shlex
import subprocess
import time

from server_preparation_setup import capped_command, mirror
from server_preparation_transport import publish_header, remote_command


_CACHE_PROBE = """
import json, os, re, sys
from pathlib import Path
base, compiler, requested, exact = sys.argv[1:]
directory = Path(base) / "producers"
try:
    if exact == "1":
        paths = [directory / requested]
    else:
        with os.scandir(directory) as scan:
            paths = [Path(entry.path) for entry in scan]
except FileNotFoundError:
    paths = []
verified = []
for path in paths:
    revision = path.name
    if not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", revision):
        continue
    receipt = path / "verified"
    binary = path / "prepare-shaders"
    try:
        valid = (path.is_dir() and not path.is_symlink() and not receipt.is_symlink()
                 and not binary.is_symlink() and binary.is_file()
                 and receipt.read_text().rstrip("\\n") ==
                 f"revision\\t{revision}\\ncompiler\\t{compiler}")
    except FileNotFoundError:
        valid = False
    if not valid:
        if revision == requested and (receipt.exists() or receipt.is_symlink()):
            raise ValueError("invalid exact frozen producer cache receipt")
        continue
    verified.append((receipt.stat().st_mtime_ns, revision))
print(json.dumps([revision for _, revision in sorted(verified, reverse=True)]))
"""


def controller_only(name):
    """Unknown paths, native source, manifests and build inputs always rebuild."""
    if any(ord(char) < 32 or ord(char) == 127 for char in name):
        return False
    path = PurePosixPath(name)
    if path.name in {"AGENTS.md", "README", "README.md", "README.rst", "README.txt"}:
        return True
    if path.parts[0] == "docs" and path.suffix in {
            ".md", ".txt", ".rst", ".adoc", ".png", ".jpg", ".jpeg", ".svg", ".gif", ".webp"}:
        return True
    if path.parent == PurePosixPath("compiled-guest/tools") and path.suffix == ".py":
        return True
    if path.parent != PurePosixPath("tools") or path.suffix != ".py":
        return False
    return (path.name in {"prepare-shaders-offline.py", "server_preparation.py",
                          "server_producer.py", "server_verified_files.py", "cpu_envelope.py",
                          "run_resources.py", "run_memory.py"} or
            path.name.startswith(("server_preparation_", "offline_preparation_")))


def equivalence(root, cached, requested):
    difference = subprocess.run([
        "git", "-C", str(root), "diff", "--no-ext-diff", "--no-renames",
        "--no-textconv", "--name-only", "-z", cached, requested, "--"], capture_output=True)
    if difference.returncode:
        return None  # A remote cache may predate the available local Git history.
    try:
        paths = [name.decode("utf-8") for name in difference.stdout.split(b"\0") if name]
    except UnicodeDecodeError:
        return None
    if not all(controller_only(name) for name in paths):
        return None
    return dict(equivalence_policy="controller-docs-v1",
                equivalence_paths=json.dumps(paths, separators=(",", ":")),
                equivalence_paths_sha256=hashlib.sha256(difference.stdout).hexdigest())


def ensure(session, identity, revision, source, base, setup, await_work):
    started = time.monotonic()
    receipt = dict(version=2, revision=revision, requested_revision=revision,
                   binary_revision=revision, compiler=identity, status="checking", elapsed_ms=0)
    receipt_path = session.directory / "build.tsv"
    publish_header(receipt_path, receipt, receipt.keys())
    session._status("producer-check", meaning="checking verified compiled-source producer; worker not started")
    cached = base + "/producers/" + revision
    executable = session.remote + "/prepare-shaders"
    expected = f"revision\t{revision}\ncompiler\t{identity}"
    probe = remote_command(["python3", "-c", _CACHE_PROBE, base, identity, revision,
                            "1" if session.producer_revision is not None else "0"])
    mode_path = session.directory / "producer-mode"
    with mode_path.open("xb") as output:
        session.run(["ssh", *session.ssh_options, session.server,
                     capped_command(probe, session.cpu_limit,
                                    session.remote_slice)], stdout=output, setup=setup)
    candidates = json.loads(mode_path.read_text())
    if not isinstance(candidates, list) or any(
            not isinstance(value, str) or not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", value)
            for value in candidates):
        raise ValueError("invalid frozen producer cache receipt")
    mode = "reused" if revision in candidates else "build"
    if mode == "build" and session.producer_revision is None:
        for candidate in candidates:
            session._check(setup)
            proof = equivalence(session.root, candidate, revision)
            if proof is not None:
                receipt.update(binary_revision=candidate, **proof)
                mode = "reused-equivalent"
                break
    receipt.update(mode=mode)
    publish_header(receipt_path, receipt, receipt.keys())
    if mode != "build":
        binary_revision = receipt["binary_revision"]
        binary_cache = base + "/producers/" + binary_revision
        # Recheck the selected receipt at copy time; never publish an alias cache
        # entry under requested_revision for a different binary_revision.
        verified = f"revision\t{binary_revision}\ncompiler\t{identity}"
        session.ssh("test \"$(cat " + shlex.quote(binary_cache + "/verified") + ")\" = " +
                    shlex.quote(verified) + " && " +
                    remote_command(["cp", binary_cache + "/prepare-shaders", executable]), setup=setup)
    if mode == "build":
        if session.producer_revision is not None:
            raise ValueError("explicit frozen producer is not cached and verified; refusing a rebuild")
        await_work()
        receipt.update(status="building")
        publish_header(receipt_path, receipt, receipt.keys())
        session._status("building", meaning="frozen producer build; exact worker not started")
        archive = session.directory / "source.tar"
        top = subprocess.check_output(["git", "-C", str(session.root), "ls-tree", "--name-only",
                                       revision], text=True).splitlines()
        # The workspace build needs source crates and manifests, not historical
        # captures or Git's tracked evidence under build/ and analysis/.
        inputs = [path for path in top if path not in ("analysis", "build", "docs", ".agents", ".pi")]
        with archive.open("xb") as output:
            session.run(["git", "-C", str(session.root), "archive", "--format=tar", revision, "--", *inputs],
                        stdout=output, setup=setup)
        mirror(session, [str(archive), session.server + ":" + session.remote + "/source.tar"], setup=setup)
        session.ssh("tar -xf " + shlex.quote(session.remote + "/source.tar") + " -C " + shlex.quote(source) +
                    " && rm " + shlex.quote(session.remote + "/source.tar"), setup=setup)
        archive.unlink()
        target = "/home/igorw/Work/zelda-rust/build/native-cpu-preparation-target"
        toolchain = "/home/igorw/Work/zelda-rust/build/toolchains/rust-1.100.0-x86_64-unknown-linux-gnu/bin"
        build = ("cd " + shlex.quote(source) + " && "
                 "if test -x " + shlex.quote(toolchain + "/rustc") + "; then "
                 "export PATH=" + shlex.quote(toolchain) + ":$PATH; fi; "
                 "export RUSTC=\"$(command -v rustc)\"; "
                 "test \"$(cargo -V | cut -d' ' -f2)\" = 1.100.0 && "
                 "test \"$(rustc -V | cut -d' ' -f2)\" = 1.100.0 && "
                 "env -u C_INCLUDE_PATH -u CPLUS_INCLUDE_PATH "
                 "CARGO_PROFILE_RELEASE_DEBUG=2 CARGO_TARGET_DIR=" + shlex.quote(target) +
                 " cargo build --release --offline --locked -p shader-prep --bin prepare-shaders && " +
                 remote_command(["cp", target + "/release/prepare-shaders", executable]))
        session._owned(build, setup=setup)
    identity_path = session.directory / "remote-compiler-id"
    with identity_path.open("xb") as output:
        session.run(["ssh", *session.ssh_options, session.server,
                     capped_command(remote_command([executable, "--compiler-id"]),
                                    session.cpu_limit, session.remote_slice)], stdout=output, setup=setup)
    if identity_path.read_text().strip() != identity:
        raise ValueError("frozen server compiler identity differs from execution device request")
    if mode == "build":
        # Publish verification last. A cancelled build/copy is never a cache hit.
        session.ssh(remote_command(["mkdir", "-p", cached]) + " && " +
                    remote_command(["cp", executable, cached + "/prepare-shaders.partial"]) + " && " +
                    remote_command(["mv", cached + "/prepare-shaders.partial", cached + "/prepare-shaders"]) +
                    " && printf '%s\\n' " + shlex.quote(expected) + " > " +
                    shlex.quote(cached + "/verified.partial") + " && " +
                    remote_command(["mv", cached + "/verified.partial", cached + "/verified"]), setup=setup)
    receipt.update(status="verified", mode=mode, elapsed_ms=int((time.monotonic() - started) * 1000))
    publish_header(receipt_path, receipt, receipt.keys())
