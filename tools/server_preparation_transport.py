"""Checked, atomic publication of the native preparation producer's files."""
from contextlib import closing
import hashlib
import os
from pathlib import Path, PurePosixPath
import re
import shlex
import sqlite3
import stat
import tempfile

from server_verified_files import Parents, VerifiedFiles, identity


HEX = re.compile(r"[0-9a-f]{64}\Z")
STAGE_PRODUCT_DIRS = {"originals", "native-artifacts", "native-eligibility"}
NATIVE_PRODUCTS = "native-products.sqlite"
PRODUCT_FILE = re.compile(
    r"(native-artifacts)/([0-9a-f]{64})\.spv-cache\Z|"
    r"(native-eligibility)/([0-9a-f]{64})\.eligibility\Z"
)


def product_locator(relative):
    name = PRODUCT_FILE.fullmatch(str(relative))
    if name is None:
        return None
    if name[1] is not None:
        return 0, bytes.fromhex(name[2]), 64 * 1024**2
    return 1, bytes.fromhex(name[4]), 4096


def product_payload(db, locator):
    row = db.execute(
        "SELECT CASE WHEN length(payload)<=?3 THEN payload END "
        "FROM products WHERE kind=?1 AND digest=?2", locator
    ).fetchone()
    if row is None:
        return None
    if not isinstance(row[0], bytes):
        raise ValueError("invalid keyed native product extent")
    return row[0]


def read_product(root, relative):
    locator = product_locator(relative)
    db = safe_destination(root, Path(NATIVE_PRODUCTS))
    if locator is None or not db.is_file():
        return None
    with closing(sqlite3.connect(f"{db.as_uri()}?mode=ro", uri=True)) as connection:
        return product_payload(connection, locator)


def publish_product(root, db, locator, data):
    kind, key, limit = locator
    if len(data) > limit:
        raise ValueError("producer file exceeds keyed native product extent")
    with closing(sqlite3.connect(db, timeout=30)) as connection:
        connection.execute("PRAGMA synchronous=NORMAL")
        with connection:
            connection.execute("BEGIN IMMEDIATE")
            same = connection.execute(
                "SELECT payload=?3 FROM products WHERE kind=?1 AND digest=?2", (kind, key, data)
            ).fetchone()
            if same != (1,):
                if same is not None:
                    revoke_archive_stage_pass(root)
                connection.execute("INSERT OR REPLACE INTO products VALUES (?,?,?)", (kind, key, data))


def revoke_archive_stage_pass(native_source):
    # Keep in sync with shader::native::ARCHIVE_STAGE_PASS. Caller owns the
    # destination profile lease; revoke before replacing or removing a key.
    try:
        (native_source / "archive-stage-pass.receipt").unlink()
    except FileNotFoundError:
        return
    fd = os.open(native_source, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def atomic_text(path, value):
    fd, temporary = tempfile.mkstemp(prefix="." + path.name + "-", dir=path.parent)
    try:
        with os.fdopen(fd, "w") as output:
            output.write(value)
            output.flush()
            os.fsync(output.fileno())
        os.replace(temporary, path)
    finally:
        if os.path.exists(temporary):
            os.unlink(temporary)


def publish_header(path, event, keys):
    atomic_text(path, "".join(f"{key}\t{event[key]}\n" for key in keys))


def relative_path(value):
    if not isinstance(value, str) or not value or "\\" in value:
        raise ValueError("invalid producer file path")
    path = PurePosixPath(value)
    if path.is_absolute() or any(part in (".", "..") for part in value.split("/")):
        raise ValueError(f"unsafe producer file path: {value!r}")
    if any(ord(char) < 32 or ord(char) == 127 for char in value):
        raise ValueError("control character in producer path")
    return path


def safe_destination(root, relative):
    target = root.joinpath(*relative.parts)
    for parent in (target, *target.parents):
        if parent == root.parent:
            break
        if parent.is_symlink():
            raise ValueError(f"symlink in native cache destination: {parent}")
    if not target.is_relative_to(root):
        raise ValueError("producer destination escaped cache")
    return target


def publish_files(session, records, *, node="server", destination_root=None, verified=None):
    root = Path(destination_root) if destination_root is not None else session.source_root
    root.mkdir(parents=True, exist_ok=True)
    owned = verified is None
    if owned:
        verified = VerifiedFiles(root)
    elif verified.root != root:
        raise ValueError("verified file owner differs from publication destination")
    try:
        _publish_files(session, records, verified, root, node)
    finally:
        if owned:
            verified.close()


def _publish_files(session, records, verified, root, node):
    if not isinstance(records, list):
        raise ValueError("producer files must be a checksum manifest")
    checked = []
    seen = set()
    local_inputs = node == "desktop" and root == session.source_root
    parents = Parents(root)
    for record in records:
        session._check()
        relative = relative_path(record["path"])
        digest = record["sha256"]
        if not isinstance(digest, str) or not HEX.fullmatch(digest):
            raise ValueError("invalid producer SHA256")
        if str(relative) in seen:
            raise ValueError("duplicate producer file")
        seen.add(str(relative))
        # The local producer already hashed these exact open file bytes and
        # proved the fstat was stable. Reuse that proof only for the SAME local
        # inode, never for a server's unrelated filesystem identity.
        stamp = record.get("identity") if local_inputs else None
        if stamp is not None:
            if not isinstance(stamp, list) or len(stamp) != 5 or any(type(v) is not int for v in stamp):
                raise ValueError("invalid local producer file identity")
            target = parents.target(str(relative))
            actual = target.stat(follow_symlinks=False)
            if not stat.S_ISREG(actual.st_mode) or identity(actual) != stamp:
                raise ValueError(f"local producer input changed after byte proof: {relative}")
            continue
        target = safe_destination(root, relative)
        if target.is_file():
            if verified.digest(target, session._check)["sha256"] == digest:
                continue
        else:
            payload = read_product(root, relative)
            if payload is not None and hashlib.sha256(payload).hexdigest() == digest:
                continue
        if node == "desktop" and root == session.source_root:
            raise ValueError(f"desktop producer file checksum mismatch: {relative}")
        checked.append((relative, digest))
    parents.validate(allow_additions=True)
    if not checked:
        return
    for relative, expected in checked:
        session._check()
        target = safe_destination(root, relative)
        db = safe_destination(root, Path(NATIVE_PRODUCTS))
        locator = product_locator(relative) if db.is_file() and not target.exists() else None
        directory = root if locator is not None else target.parent
        directory.mkdir(parents=True, exist_ok=True)
        # Keep one bounded transfer beside its owner, without per-file fsync.
        # A compact destination commits the checked bytes, not a loose copy.
        fd, temporary = tempfile.mkstemp(prefix=".transport-", dir=directory)
        try:
            with os.fdopen(fd, "w+b") as output:
                if node == "desktop":
                    local = safe_destination(session.source_root, relative)
                    payload = None if local.is_file() else read_product(session.source_root, relative)
                    if payload is not None:
                        output.write(payload)
                        actual = hashlib.sha256(payload).hexdigest()
                    else:
                        digest = hashlib.sha256()
                        with local.open("rb") as incoming:
                            while chunk := incoming.read(1024 * 1024):
                                session._check()
                                digest.update(chunk)
                                output.write(chunk)
                        actual = digest.hexdigest()
                else:
                    actual = session.fetch_file(
                        relative, output, **({"max_bytes": locator[2]} if locator is not None else {})
                    )
                output.flush()
                if actual != expected:
                    raise ValueError(f"producer file checksum mismatch: {relative}")
                if locator is not None:
                    output.seek(0)
                    publish_product(root, db, locator, output.read(locator[2] + 1))
                    continue
                stamp = identity(os.fstat(output.fileno()))
            if relative.parts[0] in STAGE_PRODUCT_DIRS and target.exists():
                revoke_archive_stage_pass(root)
            os.replace(temporary, target)
            # Rename may update ctime; verify the published object is still
            # the inode whose copied bytes were checked, then retain it.
            published = identity(target.stat())
            if published[:4] != stamp[:4]:
                raise ValueError(f"producer destination replaced during publication: {relative}")
            verified.remember(target, expected, published)
        finally:
            if os.path.exists(temporary):
                os.unlink(temporary)


def parse_request(path, expected, *, recorded_exact=False):
    request = {}
    for line in path.read_text().splitlines():
        key, value = line.split("\t", 1)
        if key in request:
            raise ValueError("duplicate preparation request key")
        request[key] = value
    required = {"version", "compiler", "source_root", "compute_subgroup_size", "dynamic_offsets",
                "cooperative_matrix", "preserved_float16", "denorm_flush_32", "fault_source",
                "optimize", "policy", "chunk_size", "scope"}
    version = request.get("version")
    if not version or not version.isascii() or not version.isdigit():
        raise ValueError("invalid preparation request version")
    schema = int(version)
    if str(schema) != version or not 5 <= schema <= 10:
        raise ValueError("unsupported preparation request version")
    if not recorded_exact and (schema != 10 or request.get("target_route") != "native"):
        raise ValueError("use native-preparation-target.tsv captured by the retained NVN host")
    if schema >= 6:
        required |= {"graphics_subgroups", "sampled_capacity_limit"}
    if schema >= 7:
        required.add("target_route")
    if schema >= 8:
        required.add("vulkan_memory_model")
    if schema >= 9:
        required.add("shader_fma")
    if schema >= 10:
        required |= {"device_subgroup_size", "max_compute_workgroup_subgroups"}
    if (set(request) != required or
            request["scope"] not in ("known", "archive", "warm") or
            request["policy"] != "chunks" or request["chunk_size"] != "5000"):
        raise ValueError("unsupported preparation request")
    if not HEX.fullmatch(request["compiler"]):
        raise ValueError("invalid requested compiler identity")
    if expected is not None and request["compiler"] != expected:
        raise ValueError("host preparation request differs from expected compiler identity")
    subgroup = int(request["compute_subgroup_size"])
    if subgroup < 1 or subgroup > 128 or subgroup & (subgroup - 1):
        raise ValueError("invalid requested subgroup")
    if schema >= 6:
        widths = request["graphics_subgroups"].split(",")
        if (len(widths) != 8 or any(not n.isascii() or not n.isdigit() for n in widths)
                or any(int(n) > 128 or (int(n) and int(n) & (int(n) - 1)) for n in widths)
                or int(widths[5]) != subgroup):
            raise ValueError("invalid V,TC,TE,G,F,C,T,M execution-device subgroup map")
        capacity = request["sampled_capacity_limit"]
        if not capacity.isascii() or not capacity.isdigit() or int(capacity) > 0xffffffff:
            raise ValueError("invalid execution-device sampled capacity limit")
    for key in ("dynamic_offsets", "cooperative_matrix", "preserved_float16", "denorm_flush_32"):
        if request[key] not in ("0", "1"):
            raise ValueError(f"invalid requested preparation boolean: {key}")
    if request["optimize"] != "1":
        raise ValueError("preparation requires optimize=1; unoptimized requests are no longer supported")
    if schema >= 8 and request["vulkan_memory_model"] not in ("0", "1"):
        raise ValueError("invalid requested Vulkan memory model")
    if schema >= 9 and request["shader_fma"] not in ("0", "1", "2", "3"):
        raise ValueError("invalid requested exact FMA widths")
    if schema >= 10:
        device_width = int(request["device_subgroup_size"])
        max_subgroups = int(request["max_compute_workgroup_subgroups"])
        if not 0 <= device_width <= 128 or (device_width and device_width & (device_width - 1)):
            raise ValueError("invalid device subgroup width")
        if not 0 <= max_subgroups <= 0xffffffff:
            raise ValueError("invalid workgroup subgroup limit")
    if request["fault_source"] != "-" and not HEX.fullmatch(request["fault_source"]):
        raise ValueError("invalid requested fault source")
    route = request.get("target_route", "legacy")
    if route not in ("native", "legacy"):
        raise ValueError("invalid preparation target route")
    if route == "native" and (request["fault_source"] != "-"
                              or (request["cooperative_matrix"] == "1" and
                                  (subgroup != 32 or request.get("vulkan_memory_model") == "0"))):
        raise ValueError("invalid native exact target (fault capture or matrix subgroup)")
    root = Path(request["source_root"])
    if not root.is_absolute() or root.name != "native-source" or root.resolve() != root:
        raise ValueError("native source root must be absolute, canonical native-source directory")
    if not root.is_dir():
        raise ValueError("native source root does not exist")
    return request, root


def remote_command(arguments):
    return shlex.join(str(argument) for argument in arguments)
