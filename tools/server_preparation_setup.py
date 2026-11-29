"""Shared CPU-bounded SSH and rsync commands for preparation and cold benchmarks."""
from server_preparation_transport import remote_command


def capped_command(script, cpu_limit, slice_name):
    # systemd's 100% is one CPU, not the whole machine. Use this host's affinity,
    # not the desktop's core count or an inherited OpenMP thread limit.
    base = remote_command([
        "systemd-run", "--user", "--scope", "--quiet", "--collect", "--slice=" + slice_name,
    ])
    if cpu_limit >= 100:
        return f"exec {base} {script}"
    available = remote_command(["python3", "-c", "import os; print(len(os.sched_getaffinity(0)))"])
    return f"quota=$(( $({available}) * {cpu_limit} )); exec {base} " + '--property=CPUQuota="$quota%" ' + script


def mirror(session, arguments, *, setup=None):
    session.run(mirror_command(session, arguments), setup=setup)


def mirror_command(session, arguments):
    path = capped_command("rsync", session.cpu_limit, session.remote_slice)
    return ["rsync", "-e", remote_command(["ssh", *session.ssh_options]),
            "--rsync-path=" + path, "--protect-args", *arguments]
