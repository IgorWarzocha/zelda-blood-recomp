"""Select exact retained stage declarations from a real run's demand receipts."""
from collections import Counter
import fcntl
import json
import os
from pathlib import Path
import re
import tempfile


LIMIT = 4096
LOG_LIMIT = 64 << 20
REQUEST = re.compile(rb"native\.live_request key=([0-9a-f]{64}) source=([0-9a-f]{64}) "
                     rb"(?:(graphics)=([0-9a-f]{64})|(compute)=([0-9a-f]{16}\.compute))\n")
COMPILER = re.compile(rb"nvn: pipeline preparation finished native=true compiler=([0-9a-f]{64});")
ROSTER = "observed-shader-roster.tsv"
PER_SOURCE = 8
ROSTER_LIMIT = LIMIT * 140
ROW = re.compile(r"[0-9a-f]{64}\t(?:graphics\t[0-9a-f]{64}|compute\t[0-9a-f]{16}\.compute)\Z")


class NoReceipts(ValueError):
    pass


def select(run, profile):
    run = run.resolve(strict=True)
    with (run / "run.json").open("rb") as stream:
        manifest = json.loads(stream.read(1 << 20))
    if Path(manifest["profile"]).resolve(strict=True) != profile:
        raise ValueError("captured run did not use the selected native profile")
    if not (run / "result.json").is_file():
        raise ValueError("selection requires a finished game run")
    log = run / "game.err"
    selected = {}
    compiler = None
    with log.open("rb") as stream:
        size = log.stat().st_size
        if size > LOG_LIMIT:
            raise ValueError("captured shader demand log exceeds its size bound")
        while size and (line := stream.readline(min(size, 65536))):
            size -= len(line)
            if match := COMPILER.match(line):
                actual = match[1].decode()
                if compiler not in (None, actual):
                    raise ValueError("captured compiler identity changed within the run")
                compiler = actual
            if not line.startswith(b"native.live_request "):
                continue
            match = REQUEST.fullmatch(line)
            if match is None:
                raise ValueError("malformed retained live shader demand receipt")
            key, source, graphics, graphic_name, compute, compute_name = match.groups()
            kind, name = (graphics, graphic_name) if graphics else (compute, compute_name)
            row = (kind.decode(), name.decode())
            proof = (key.decode(), source.decode())
            if selected.setdefault(row, proof) != proof:
                raise ValueError("one exact recorded declaration has conflicting live executable keys")
            if len(selected) > LIMIT:
                raise ValueError("run exceeded the bounded 4096-declaration preparation roster")
    if not selected:
        raise NoReceipts("run has no exact live shader demand receipts; source hashes alone cannot select variants")
    if compiler is None:
        raise ValueError("no native compiler identity in the captured run")
    return "".join(f"{kind}\t{name}\n" for kind, name in selected), compiler, [
        dict(kind=kind, record=name, executable=key, source=source)
        for (kind, name), (key, source) in selected.items()
    ]


def update_roster(run, profile):
    """Keep one bounded source index, filled only by real live declarations."""
    try:
        _, _, observed = select(run, profile.resolve())
    except NoReceipts:
        return
    path = profile / "shader-cache/native-source" / ROSTER
    latest = [f"{row['source']}\t{row['kind']}\t{row['record']}" for row in observed]
    with os.fdopen(os.open(profile / "native-profile.lock", os.O_RDWR | os.O_NOFOLLOW), "r+b") as lease:
        fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
        try:
            with path.open("rb") as prior:
                previous = prior.read(ROSTER_LIMIT + 1)
            if len(previous) > ROSTER_LIMIT:
                raise ValueError("observed shader roster exceeds its size bound")
            prev = previous.decode("ascii").splitlines()
            if any(not ROW.fullmatch(line) for line in prev):
                raise ValueError("invalid observed shader roster row")
        except FileNotFoundError:
            previous, prev = b"", []
        accepted, counts = [], Counter()
        for row in dict.fromkeys([*latest, *prev]):
            source = row[:64]
            if counts[source] < PER_SOURCE:
                accepted.append(row)
                counts[source] += 1
            if len(accepted) == LIMIT:
                break
        value = ("\n".join(accepted) + "\n").encode("ascii")
        if value == previous:
            return
        with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as pending:
            try:
                pending.write(value)
                pending.close()
                Path(pending.name).replace(path)
            finally:
                Path(pending.name).unlink(missing_ok=True)
