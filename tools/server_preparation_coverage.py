"""Progress is not a durable product; final coverage is checked after exit."""
import json

from server_preparation_transport import HEX, atomic_text, publish_files, relative_path


def records(files, inventory):
    if not isinstance(files, list) or len(files) != 1:
        raise ValueError("coverage needs one checksummed manifest")
    record = files[0]
    path = relative_path(record["path"])
    digest = record["sha256"]
    if not isinstance(digest, str) or not HEX.fullmatch(digest):
        raise ValueError("invalid coverage manifest checksum")
    prefix = f"native-offline-coverage/{inventory['compiler']}/{inventory['work']}"
    expected = prefix + (".json" if inventory["version"] == 3 else f"/{digest}.json")
    if str(path) != expected:
        raise ValueError("coverage snapshot does not bind its producer inventory/work/checksum")
    return files


def progress(session, node, event, inventory):
    for key in ("declared_programs", "declared_stages", "unresolved_declarations"):
        if type(event.get(key)) is not int or event[key] < 0:
            raise ValueError("invalid offline coverage progress count")
    records(event["files"], inventory)
    atomic_text(session.directory / (node + "-coverage-progress.json"), json.dumps(event) + "\n")
    mode = "legacy-v3-mutable-progress-only" if inventory["version"] == 3 else "immutable-progress-snapshot"
    session._status("preparing", coverage_transport=mode, coverage_final="checked-after-producer-exit")


def completed(session, node, event, inventory):
    files = records(event["coverage_files"], inventory)
    destination = session.directory / "coverage" / node
    publish_files(session, files, node=node, destination_root=destination)
    atomic_text(session.directory / (node + "-coverage-files.json"), json.dumps(files) + "\n")
    return [{**record, "path": str((destination / record["path"]).relative_to(session.directory))}
            for record in files]
