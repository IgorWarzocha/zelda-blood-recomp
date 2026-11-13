"""Frozen producer builds and exact selected game-input mirroring."""
from pathlib import Path
import re
import shlex
import subprocess
import time

from server_preparation_transport import atomic_text, publish_header, relative_path, safe_destination, remote_command


def capped_command(script, cpu_limit, slice_name):
    # systemd's 100% is one CPU, not the whole machine. Use this host's affinity,
    # not the desktop's core count or an inherited OpenMP thread limit.
    available = remote_command(["python3", "-c", "import os; print(len(os.sched_getaffinity(0)))"])
    return (f"quota=$(( $({available}) * {cpu_limit} )); exec " + remote_command([
        "systemd-run", "--user", "--scope", "--quiet", "--collect", "--slice=" + slice_name,
    ]) + ' --property=CPUQuota="$quota%" ' + script)


def mirror(session, arguments):
    path = capped_command("rsync", session.cpu_limit, session.remote_slice)
    session.run(["rsync", "--rsync-path=" + path, "--protect-args", *arguments])


def prepare(session, request, *, live_only=False):
    identity = request["compiler"]
    base = session.remote_root + "/" + identity
    session.remote = base + "/runs/" + session.token
    session.remote_cache = "/home/igorw/Work/zelda-rust/build/native-preparation-assets/warm-cache"
    revision = subprocess.check_output(["git", "-C", str(session.root), "rev-parse", "HEAD"], text=True).strip()
    if not re.fullmatch(r"[0-9a-f]{40,64}", revision):
        raise ValueError("invalid canonical source revision")
    source = base + "/source-" + revision
    atomic_text(session.directory / "source-revision", revision + "\n")
    session.ssh("mkdir -p " + remote_command([session.remote, source, session.remote_cache + "/native-source"]))
    helper = Path(__file__).with_name("server_preparation_remote.py")
    mirror(session, [str(helper), session.server + ":" + session.remote + "/helper.py"])
    mirror(session, [str(helper.with_name("server_cold_remote.py")),
                     session.server + ":" + session.remote + "/cold.py"])
    session._acquire_lease()
    session._status("building", meaning="frozen producer build; exact worker not started")
    started = time.monotonic()
    receipt = dict(version=1, revision=revision, compiler=identity, status="building", elapsed_ms=0)
    publish_header(session.directory / "build.tsv", receipt, receipt.keys())
    archive = session.directory / "source.tar"
    with archive.open("xb") as output:
        session.run(["git", "-C", str(session.root), "archive", "--format=tar", revision], stdout=output)
    mirror(session, [str(archive), session.server + ":" + session.remote + "/source.tar"])
    session.ssh("tar -xf " + shlex.quote(session.remote + "/source.tar") + " -C " + shlex.quote(source) +
                " && rm " + shlex.quote(session.remote + "/source.tar"))
    archive.unlink()
    target = "/home/igorw/Work/zelda-rust/build/native-cpu-preparation-target"
    build = ("cd " + shlex.quote(source) + " && env -u C_INCLUDE_PATH -u CPLUS_INCLUDE_PATH "
             "CARGO_PROFILE_RELEASE_DEBUG=2 CARGO_TARGET_DIR=" + shlex.quote(target) +
             " cargo build --release --offline --locked -p host --bin prepare-shaders && "
             "cp " + shlex.quote(target + "/release/prepare-shaders") + " " +
             shlex.quote(session.remote + "/prepare-shaders"))
    session._owned(build)
    identity_path = session.directory / "remote-compiler-id"
    with identity_path.open("xb") as output:
        session.run(["ssh", "-oBatchMode=yes", session.server,
                     capped_command(remote_command([session.remote + "/prepare-shaders", "--compiler-id"]),
                                    session.cpu_limit, session.remote_slice)], stdout=output)
    if identity_path.read_text().strip() != identity:
        raise ValueError("frozen server compiler identity differs from execution device request")
    receipt.update(status="verified", elapsed_ms=int((time.monotonic() - started) * 1000))
    publish_header(session.directory / "build.tsv", receipt, receipt.keys())
    if live_only:
        session._status("live-ready", meaning="exact cold inputs mirrored on demand; no archive discovery")
        return
    session._status("mirroring")
    if request["scope"] == "known":
        manifest = session.directory / "source-files.tsv"
        files = manifest.read_text().splitlines()
        if not files or len(files) != len(set(files)):
            raise ValueError("known request source manifest is empty or duplicated")
        for name in files:
            relative = relative_path(name)
            if relative.parts[0] not in ("native-direct", "originals"):
                raise ValueError("unexpected known request input directory")
            if not safe_destination(session.source_root, relative).is_file():
                raise ValueError("known request input is not a regular file")
        mirror(session, ["-rt", "--checksum", "--no-links", "--files-from=" + str(manifest),
                         str(session.source_root) + "/", session.server + ":" + session.remote_cache + "/native-source/"])
        mirror(session, [str(manifest), session.server + ":" + session.remote + "/source-files.tsv"])
        mirror(session, [str(session.directory / "request.tsv"), session.server + ":" + session.remote + "/request.tsv"])
        session._status("known-requests", meaning="exact request inputs only; no RomFS mirroring or archive discovery")
        return
    # Excluded products retain successful work across cancellation and retries.
    excludes = ["--exclude=/native-artifacts/", "--exclude=/native-eligibility/",
                "--exclude=/" + "?" * 64 + "/"]
    mirror(session, ["-rt", "--checksum", "--no-links", "--delete", *excludes,
                     str(session.source_root) + "/", session.server + ":" + session.remote_cache + "/native-source/"])
    romfs = session.game_root / "oot-update/romfs"
    if not (romfs / "index.json").is_file() or not (romfs / "romfs.bin").is_file():
        raise ValueError("selected game root lacks actual RomFS index/blob")
    mirror(session, ["-rL", "--checksum", "--delete", str(romfs) + "/",
                     session.server + ":" + session.remote_romfs + "/"])
    mirror(session, [str(session.directory / "request.tsv"), session.server + ":" + session.remote + "/request.tsv"])
    session._status("discovering")
