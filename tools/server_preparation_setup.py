"""Frozen producer builds and exact selected game-input mirroring."""
from pathlib import Path
from concurrent.futures import ThreadPoolExecutor
import re
import subprocess

from server_preparation_transport import atomic_text, relative_path, safe_destination, remote_command


def capped_command(script, cpu_limit, slice_name):
    # systemd's 100% is one CPU, not the whole machine. Use this host's affinity,
    # not the desktop's core count or an inherited OpenMP thread limit.
    available = remote_command(["python3", "-c", "import os; print(len(os.sched_getaffinity(0)))"])
    return (f"quota=$(( $({available}) * {cpu_limit} )); exec " + remote_command([
        "systemd-run", "--user", "--scope", "--quiet", "--collect", "--slice=" + slice_name,
    ]) + ' --property=CPUQuota="$quota%" ' + script)


def mirror(session, arguments):
    session.run(mirror_command(session, arguments))


def mirror_command(session, arguments):
    path = capped_command("rsync", session.cpu_limit, session.remote_slice)
    return ["rsync", "-e", remote_command(["ssh", *session.ssh_options]),
            "--rsync-path=" + path, "--protect-args", *arguments]


def prepare(session, request):
    from server_producer import ensure
    from server_preparation_mirror import sync

    identity = request["compiler"]
    base = session.remote_root + "/" + identity
    session.remote = base + "/runs/" + session.token
    session.remote_cache = "/home/igorw/Work/zelda-rust/build/native-preparation-assets/warm-cache"
    selected = session.producer_revision or "HEAD"
    revision = subprocess.check_output(["git", "-C", str(session.root), "rev-parse", "--verify",
                                        selected + "^{commit}"], text=True).strip()
    if not re.fullmatch(r"[0-9a-f]{40,64}", revision):
        raise ValueError("invalid canonical source revision")
    source = base + "/source-" + revision
    atomic_text(session.directory / "source-revision", revision + "\n")
    session.ssh("mkdir -p " + remote_command([session.remote, source, session.remote_cache + "/native-source"]))
    helper = Path(__file__).with_name("server_preparation_remote.py")
    mirror(session, [str(helper.with_name("cpu_envelope.py")), session.server + ":" + session.remote + "/cpu_envelope.py"])
    mirror(session, [str(helper), session.server + ":" + session.remote + "/helper.py"])
    mirror(session, [str(helper.with_name("server_verified_files.py")),
                     session.server + ":" + session.remote + "/verified-files.py"])
    session._acquire_lease()
    # Producer checking/building, immutable RomFS verification and desktop
    # discovery have no data dependency. Only native inputs await discovery.
    romfs = session.game_root / "oot-update/romfs"
    if request["scope"] != "known" and (
            not (romfs / "index.json").is_file() or not (romfs / "romfs.bin").is_file()):
        raise ValueError("selected game root lacks actual RomFS index/blob")
    with ThreadPoolExecutor(max_workers=2) as pool:
        tasks = [pool.submit(ensure, session, identity, revision, source, base)]
        if request["scope"] != "known":
            tasks.append(pool.submit(sync, session, romfs, session.remote_romfs, "romfs-source"))
        # Report an independent setup failure immediately to the actor, not
        # after it has waited for unrelated discovery or file hashing.
        for task in tasks:
            task.add_done_callback(session.pipeline.setup_result)
        try:
            native_inputs(session, request, sync)
            for task in tasks:
                task.result()
        except Exception as error:
            session.pipeline.setup_error(error)
            raise
    session._status("discovering")


def native_inputs(session, request, sync):
    files = session.pipeline.wait_desktop_discovery()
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
        mirror(session, [str(manifest), session.server + ":" + session.remote + "/source-files.tsv"])
    sync(session, session.source_root, session.remote_cache + "/native-source", "native", files,
         prune=request["scope"] != "known")
    mirror(session, [str(session.directory / "request.tsv"), session.server + ":" + session.remote + "/request.tsv"])
