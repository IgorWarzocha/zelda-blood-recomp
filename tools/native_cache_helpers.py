"""Shared helpers for native shader cache tools."""
import os
from pathlib import Path, PurePosixPath
import re


HEX = re.compile(r"[0-9a-f]{64}\Z")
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
