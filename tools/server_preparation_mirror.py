"""Content-verified mirroring without re-reading unchanged game containers."""
import json
from pathlib import Path

from server_preparation_transport import atomic_text, remote_command
from server_verified_files import snapshot, validate


def sync(session, root, destination, mode, selected=None):
    from server_preparation_setup import capped_command, mirror

    root = Path(root)
    label = "romfs" if mode == "romfs-source" else "native"
    remote_mode = "romfs" if label == "romfs" else "native-destination"
    helper = session.remote + "/verified-files.py"
    mirror(session, [str(Path(__file__).with_name("server_verified_files.py")),
                     session.server + ":" + helper])
    local = snapshot(root, mode, selected, session._check)
    wanted = session.directory / (label + "-mirror-wanted.json")
    atomic_text(wanted, json.dumps(local))
    remote_wanted = session.remote + "/" + wanted.name
    mirror(session, [str(wanted), session.server + ":" + remote_wanted])

    def inventory(suffix, selection, action="snapshot"):
        output = session.directory / (label + "-mirror-" + suffix + ".json")
        command = remote_command(["python3", helper, action, destination, remote_mode, selection])
        with output.open("wb") as stream:
            session.run(["ssh", *session.ssh_options, session.server,
                         capped_command(command, session.cpu_limit, session.remote_slice)], stdout=stream)
        return json.loads(output.read_text())

    # A known request touches only its exact union, including on a cold mirror.
    remote = inventory("before", remote_wanted, "snapshot-existing")
    changed = [name for name, record in local.items()
               if remote.get(name, {}).get("sha256") != record["sha256"]]
    if changed:
        files = session.directory / (label + "-mirror-changed.txt")
        atomic_text(files, "".join(name + "\n" for name in changed))
        arguments = ["-rt", "--ignore-times", "--files-from=" + str(files)]
        arguments += ["-L"] if label == "romfs" else ["--no-links"]
        mirror(session, [*arguments, str(root) + "/", session.server + ":" + destination + "/"])
    # Never certify an rsync quick-check: changed destinations are hashed once,
    # unchanged ones retain their verified exact inode/nanosecond receipt.
    after = inventory("after", remote_wanted)
    if {name: record["sha256"] for name, record in after.items()} != {
            name: record["sha256"] for name, record in local.items()}:
        raise ValueError("mirrored input content differs from selected game inputs")
    validate(root, local, mode, selected)
    # Finalisation checks the destination's own identities, not the unrelated
    # device/inode identities of the desktop copy.
    remote_verified = session.remote + "/" + label + "-mirror-verified.json"
    mirror(session, [str(session.directory / (label + "-mirror-after.json")),
                     session.server + ":" + remote_verified])
    action = "prune" if selected is None else "validate"
    session.ssh(remote_command(["python3", helper, action, destination, remote_mode, remote_verified]))
    validate(root, local, mode, selected)
    session._status("mirroring", meaning=f"verified {label} inputs; transferred {len(changed)} changed files")
