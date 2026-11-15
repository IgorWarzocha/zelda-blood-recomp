"""Content-verified mirroring without re-reading unchanged game containers."""
import json
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from server_preparation_transport import atomic_text, remote_command
from server_verified_files import names, snapshot, validate
from server_preparation_transfer import output_records, phase_progress, transfer


def sync(session, root, destination, mode, selected=None, *, prune=False, proofs=None):
    from server_preparation_setup import capped_command, mirror

    root = Path(root)
    label = "romfs" if mode == "romfs-source" else "native"
    remote_mode = "romfs" if label == "romfs" else "native-destination"
    helper = session.remote + "/verified-files.py"
    selection = tuple(sorted(selected)) if selected is not None else tuple(sorted(names(root, mode)))
    wanted = session.directory / (label + "-mirror-wanted.json")
    atomic_text(wanted, json.dumps(proofs if proofs is not None else selection, separators=(",", ":")))
    remote_wanted = session.remote + "/" + wanted.name
    mirror(session, [str(wanted), session.server + ":" + remote_wanted])

    def inventory(suffix, selection, action="snapshot"):
        command = remote_command(["python3", helper, action, destination, remote_mode, selection, "--progress"])
        result = None
        progress = phase_progress(session, "verifying-remote", label)
        def receive(line):
            nonlocal result
            event = json.loads(line)
            kind = event.pop("kind")
            if kind == "verification-progress":
                progress(event)
            elif kind == "snapshot" and result is None:
                result = event["files"]
            else:
                raise ValueError("unexpected verified mirror output")
        output_records(session, ["ssh", *session.ssh_options, session.server,
                                capped_command(command, session.cpu_limit, session.remote_slice)], receive, log_output=False)
        if result is None:
            raise ValueError("verified mirror snapshot is missing")
        return result

    # Current archive inputs arrive with the Rust producer's checked SHA/fstat
    # proof. The actor verified local inode ownership already: no Python cache
    # walk, rehash or SQLite resnapshot before the server can work.
    if proofs is not None:
        if set(proofs) != set(selection) or any("identity" not in row for row in proofs.values()):
            raise ValueError("prepared input union lacks local producer byte proofs")
        local = {name: {"sha256": row["sha256"], "identity": row["identity"]}
                 for name, row in proofs.items()}
        remote = inventory("before", remote_wanted, "compare-inputs")
    else:
        with ThreadPoolExecutor(max_workers=1) as pool:
            pending = pool.submit(inventory, "before", remote_wanted, "snapshot-existing")
            pending.add_done_callback(session.pipeline.setup_result)
            try:
                local = snapshot(root, mode, selection, session._check,
                                 phase_progress(session, "verifying-local", label))
                remote = pending.result()
            except Exception as error:
                session.pipeline.setup_error(error)
                raise
    changed = [name for name, record in local.items()
               if remote.get(name, {}).get("sha256") != record["sha256"]]
    if changed:
        files = session.directory / (label + "-mirror-changed.txt")
        atomic_text(files, "".join(name + "\n" for name in changed))
        arguments = ["-rt", "--ignore-times", "--files-from=" + str(files)]
        arguments += ["-L"] if label == "romfs" else ["--no-links"]
        transfer(session, [*arguments, str(root) + "/", session.server + ":" + destination + "/"],
                 len(changed), sum(local[name]["identity"][2] for name in changed), label)
    # Never certify an rsync quick-check: changed destinations are hashed once,
    # unchanged ones retain their verified exact inode/nanosecond receipt.
    after = dict(remote)
    if changed:
        changed_manifest = session.directory / (label + "-mirror-changed.json")
        atomic_text(changed_manifest, json.dumps(
            {name: local[name] for name in changed} if proofs is not None else changed))
        remote_changed = session.remote + "/" + changed_manifest.name
        mirror(session, [str(changed_manifest), session.server + ":" + remote_changed])
        after.update(inventory("after", remote_changed,
                               "compare-inputs" if proofs is not None else "snapshot"))
    if proofs is None:
        atomic_text(session.directory / (label + "-mirror-after.json"), json.dumps(after))
    if {name: record["sha256"] for name, record in after.items()} != {
            name: record["sha256"] for name, record in local.items()}:
        raise ValueError("mirrored input content differs from selected game inputs")
    if proofs is None:
        # Legacy selected requests lack the producer's native byte/inode proof.
        remote_verified = session.remote + "/" + label + "-mirror-verified.json"
        mirror(session, [str(session.directory / (label + "-mirror-after.json")),
                         session.server + ":" + remote_verified])
        session.ssh(remote_command(["python3", helper, "prune" if selected is None or prune else "validate",
                                    destination, remote_mode, remote_verified]))
        validate(root, local, mode, selected)
    # Prepared inputs were proved by the local Rust owner. The server hashes
    # its exact input union again before its header/first claim, which the actor
    # compares with these selected SHAs. Do not serialize two more global
    # Python stat walks or upload the same 58k receipts back to their owner.
    atomic_text(session.directory / (label + "-mirror-summary.json"), json.dumps(dict(
        files_total=len(local), bytes_total=sum(record["identity"][2] for record in local.values()),
        transferred_files=len(changed), transferred_bytes=sum(local[name]["identity"][2] for name in changed))))
