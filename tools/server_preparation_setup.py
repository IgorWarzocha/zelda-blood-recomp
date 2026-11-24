"""Frozen producer identity and bounded server preparation admission."""
from pathlib import Path
import re
import subprocess

from server_preparation_transport import atomic_text, remote_command


class SetupObsolete(Exception):
    """The desktop exhausted the plan before the server acquired any work."""


def capped_command(script, cpu_limit, slice_name):
    # systemd's 100% is one CPU, not the whole machine. Use this host's affinity,
    # not the desktop's core count or an inherited OpenMP thread limit.
    available = remote_command(["python3", "-c", "import os; print(len(os.sched_getaffinity(0)))"])
    return (f"quota=$(( $({available}) * {cpu_limit} )); exec " + remote_command([
        "systemd-run", "--user", "--scope", "--quiet", "--collect", "--slice=" + slice_name,
    ]) + ' --property=CPUQuota="$quota%" ' + script)


def mirror(session, arguments, *, setup=None):
    session.run(mirror_command(session, arguments), setup=setup)


def mirror_command(session, arguments):
    path = capped_command("rsync", session.cpu_limit, session.remote_slice)
    return ["rsync", "-e", remote_command(["ssh", *session.ssh_options]),
            "--rsync-path=" + path, "--protect-args", *arguments]


def open_producer(session, request, setup):
    identity = request["compiler"]
    base = session.remote_root + "/" + identity
    session.remote = base + "/runs/" + session.token
    session.remote_cache = session.remote + "/selected"
    selected = session.producer_revision or "HEAD"
    revision = subprocess.check_output(["git", "-C", str(session.root), "rev-parse", "--verify",
                                        selected + "^{commit}"], text=True).strip()
    if not re.fullmatch(r"[0-9a-f]{40,64}", revision):
        raise ValueError("invalid canonical source revision")
    source = base + "/source-" + revision
    atomic_text(session.directory / "source-revision", revision + "\n")
    session.ssh("mkdir -p " + remote_command([session.remote, source]), setup=setup)
    helper = Path(__file__).with_name("server_preparation_remote.py")
    mirror(session, [str(helper.with_name("cpu_envelope.py")), session.server + ":" + session.remote + "/cpu_envelope.py"],
           setup=setup)
    mirror(session, [str(helper), session.server + ":" + session.remote + "/helper.py"], setup=setup)
    mirror(session, [str(helper.with_name("server_preparation_packet.py")),
                     session.server + ":" + session.remote + "/packet.py"], setup=setup)
    session._acquire_lease(setup=setup)
    session.ssh(remote_command(["python3", session.remote + "/packet.py", session.remote, "--check"]), setup=setup)
    return identity, revision, source, base
