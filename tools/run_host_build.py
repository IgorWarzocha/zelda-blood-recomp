"""Build the Blood host and retain source and binary provenance."""
import hashlib
import json
import os
import shutil
import subprocess
import time


def source_identity():
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    changes = subprocess.check_output(["git", "diff", "--no-ext-diff", "--binary", revision])
    untracked = subprocess.check_output(["git", "ls-files", "--others", "--exclude-standard", "-z"])
    return dict(revision=revision, tracked_dirty=bool(changes),
                tracked_diff_sha256=hashlib.sha256(changes).hexdigest(),
                untracked_content_unattested=bool(untracked))


def attest_binary(out, sha256):
    path = out / "build-result.json"
    result = json.loads(path.read_text())
    result["executable_sha256"] = sha256
    path.write_text(json.dumps(result, indent=2) + "\n")


def blood_compiler():
    return shutil.which("blood") or os.path.expanduser("~/.blood/bin/blood")


def build_blood(out, env, executable):
    """Build the Blood host, with the symbols CPU samples need."""
    source = source_identity()
    executable.parent.mkdir(parents=True, exist_ok=True)
    started = time.monotonic()
    with (out / "build.log").open("x") as log:
        code = subprocess.run([blood_compiler(), "build", "host.main", "--symbols", "-o", str(executable)],
                              cwd="blood", env=env, stdout=log, stderr=subprocess.STDOUT).returncode
    version = subprocess.run([blood_compiler(), "--version"], capture_output=True, text=True).stdout.strip()
    (out / "build-result.json").write_text(json.dumps(dict(
        exit_code=code, elapsed_seconds=time.monotonic() - started, source_at_start=source,
        tracked_source_unchanged=source == source_identity(), toolchain=dict(blood=version))) + "\n")
    return code
