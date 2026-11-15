"""Frozen producer builds and exact selected game-input mirroring."""
from pathlib import Path
from concurrent.futures import ThreadPoolExecutor
import hashlib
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
    # The checked desktop plan is the discovery product. A second raw-RomFS
    # mirror/parse is not a dependency of server compilation.
    with ThreadPoolExecutor(max_workers=1) as pool:
        tasks = [pool.submit(ensure, session, identity, revision, source, base)]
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
    proofs = files if request["scope"] == "archive" else None
    if proofs is not None:
        pointer = "asset-discovery-plan.tsv"
        if pointer not in proofs:
            raise ValueError("archive input union lacks the checked desktop discovery plan")
        fields = dict(line.split("\t", 1) for line in
                      (session.source_root / pointer).read_text().splitlines())
        plan = fields["plan"]
        relative_path(plan)
        if plan not in proofs or proofs[plan]["sha256"] != fields["plan_sha256"]:
            raise ValueError("desktop discovery plan does not match its frozen input proof")
        session.discovery_plan = (plan, fields["plan_sha256"])
        selection = session.directory / "prepared-input-selection.tsv"
        lines = []
        for name in sorted(proofs):
            path = Path(name)
            if path.parent == Path("native-direct") and path.suffix == ".compute":
                lines.append("compute\t" + name + "\n")
            elif path.parent == Path("native-graphics-requests") and path.suffix == ".request":
                lines.append("graphics\t" + path.stem + "\n")
        atomic_text(selection, "".join(lines))
        session.input_selection_sha = hashlib.sha256(selection.read_bytes()).hexdigest()
        mirror(session, [str(selection), session.server + ":" + session.remote + "/prepared-input-selection.tsv"])
    sync(session, session.source_root, session.remote_cache + "/native-source", "native", files,
         proofs=proofs)
    mirror(session, [str(session.directory / "request.tsv"), session.server + ":" + session.remote + "/request.tsv"])
