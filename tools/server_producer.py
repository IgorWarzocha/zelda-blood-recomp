"""Frozen producer binaries are reusable only for the complete source revision."""
import shlex
import time

from server_preparation_setup import capped_command, mirror
from server_preparation_transport import publish_header, remote_command


def ensure(session, identity, revision, source, base):
    started = time.monotonic()
    receipt = dict(version=1, revision=revision, compiler=identity, status="checking", elapsed_ms=0)
    receipt_path = session.directory / "build.tsv"
    publish_header(receipt_path, receipt, receipt.keys())
    session._status("producer-check", meaning="checking exact source-revision producer; worker not started")
    cached = base + "/producers/" + revision
    executable = session.remote + "/prepare-shaders"
    expected = f"revision\t{revision}\ncompiler\t{identity}"
    probe = ("if test -f " + shlex.quote(cached + "/verified") + "; then "
             "test \"$(cat " + shlex.quote(cached + "/verified") + ")\" = " + shlex.quote(expected) +
             " || exit 1; " + remote_command(["cp", cached + "/prepare-shaders", executable]) +
             " && printf 'reused\\n'; else printf 'build\\n'; fi")
    mode_path = session.directory / "producer-mode"
    with mode_path.open("xb") as output:
        session.run(["ssh", "-oBatchMode=yes", "-oConnectTimeout=10", session.server,
                     capped_command("sh -c " + shlex.quote(probe), session.cpu_limit,
                                    session.remote_slice)], stdout=output)
    mode = mode_path.read_text().strip()
    if mode not in ("reused", "build"):
        raise ValueError("invalid frozen producer cache receipt")
    if mode == "build":
        if session.producer_revision is not None:
            raise ValueError("explicit frozen producer is not cached and verified; refusing a rebuild")
        receipt.update(status="building")
        publish_header(receipt_path, receipt, receipt.keys())
        session._status("building", meaning="frozen producer build; exact worker not started")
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
                 " cargo build --release --offline --locked -p host --bin prepare-shaders && " +
                 remote_command(["cp", target + "/release/prepare-shaders", executable]))
        session._owned(build)
    identity_path = session.directory / "remote-compiler-id"
    with identity_path.open("xb") as output:
        session.run(["ssh", "-oBatchMode=yes", "-oConnectTimeout=10", session.server,
                     capped_command(remote_command([executable, "--compiler-id"]),
                                    session.cpu_limit, session.remote_slice)], stdout=output)
    if identity_path.read_text().strip() != identity:
        raise ValueError("frozen server compiler identity differs from execution device request")
    if mode == "build":
        # Publish verification last. A cancelled build/copy is never a cache hit.
        session.ssh(remote_command(["mkdir", "-p", cached]) + " && " +
                    remote_command(["cp", executable, cached + "/prepare-shaders.partial"]) + " && " +
                    remote_command(["mv", cached + "/prepare-shaders.partial", cached + "/prepare-shaders"]) +
                    " && printf '%s\\n' " + shlex.quote(expected) + " > " +
                    shlex.quote(cached + "/verified.partial") + " && " +
                    remote_command(["mv", cached + "/verified.partial", cached + "/verified"]))
    receipt.update(status="verified", mode=mode, elapsed_ms=int((time.monotonic() - started) * 1000))
    publish_header(receipt_path, receipt, receipt.keys())
