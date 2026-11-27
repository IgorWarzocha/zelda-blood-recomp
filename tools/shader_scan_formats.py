"""Versioned, read-only prefixes of retained shader records (no compiler).

These are diagnostic readers, not runtime admission. They validate the
envelopes, identities and the fields they read, not the complete typed ABI.
"""
from collections import Counter
import ctypes
from functools import lru_cache
import hashlib
import re
import struct


MAX_RECORD = 64 << 20
REQUEST_ABI = 1
STAGES = ("vertex", "tess-control", "tess-eval", "geometry",
          "fragment", "compute", "task", "mesh")
HEX = re.compile(r"[0-9a-f]{64}\Z")
FLOWS = ("Structured", "BlockDispatch", "InstructionDispatch")


def sha(data):
    return hashlib.sha256(data).digest()


def u32(data, offset):
    return struct.unpack_from("<I", data, offset)[0]


def bounded(path, limit=MAX_RECORD):
    with path.open("rb") as stream:
        data = stream.read(limit + 1)
    if len(data) > limit:
        raise ValueError("record exceeds ingestion limit")
    return data


def checked(path, magic, minimum, expected_sha=None):
    data = bounded(path)
    if len(data) < minimum + 32 or not data.startswith(magic):
        raise ValueError("unsupported record version or truncated header")
    view = memoryview(data)
    if sha(view[:-32]) != view[-32:]:
        raise ValueError("record checksum mismatch")
    if expected_sha and sha(view).hex() != expected_sha:
        raise ValueError("record bytes differ from producer receipt")
    return view[:-32]


def archive_inventory(root):
    # shader/src/archive/inventory.rs: repeated declarations do not add originals.
    data = checked(root / "native-programs.inventory", b"TKASI001", 12)
    count = u32(data, 8)
    at = 12
    originals = {}
    for _ in range(count):
        name_size = u32(data, at)
        at += 4 + name_size
        stages = u32(data, at)
        at += 4
        if stages > 8 or at + stages * 36 > len(data):
            raise ValueError("invalid archive declaration extent")
        for _ in range(stages):
            stage = u32(data, at)
            if stage >= len(STAGES):
                raise ValueError("unsupported archive stage")
            key = data[at + 4:at + 36].hex()
            old_stage, rows = originals.get(key, (stage, 0))
            if stage != old_stage:
                raise ValueError("archive original has conflicting stages")
            originals[key] = stage, rows + 1
            at += 36
    if at != len(data):
        raise ValueError("archive inventory has trailing bytes")
    return count, originals, sha(data).hex()


def source_record(root, original):
    # shader/src/ampere/{mod,provenance}.rs. Older records include padded
    # archive slices; only declared extents participate in either identity.
    data = checked(root / "originals" / (original + ".source"), b"TKNOR001", 72)
    nc, ng, nt, task_id = struct.unpack_from("<4Q", data, 40)
    if (data[8:40].hex() != original or nc < 0xb7 or ng < 16 or
            nc + ng + nt != len(data) - 72 or bool(nt) != bool(task_id) or
            (nt and nt < 0x5e)):
        raise ValueError("invalid original source spans/identity")
    control = data[72:72 + nc]
    code = data[72 + nc:72 + nc + ng]
    task = data[72 + nc + ng:]
    if (u32(control, 0), u32(control, 4)) != (0x98761234, 0xc9):
        raise ValueError("unsupported Ampere control header")
    length = u32(control, 0x38)
    c0, c1 = struct.unpack_from("<2I", control, 0x40)
    nc, ng = u32(control, 0x30) or 0xd8, max(length, c1)
    if not 0xb7 <= nc <= len(control) or not 16 <= ng <= len(code) or c1 < c0:
        raise ValueError("invalid declared original spans")
    control, code = control[:nc], code[:ng]
    kind = control[0x56]
    if nt and (u32(control, 8) != 0x14 or kind not in (6, 7)):
        raise ValueError("unexpected task attachment")
    archive = hashlib.sha256()
    for part in (control, code, task):
        archive.update(struct.pack("<Q", len(part)))
        archive.update(part)
    archive.update(struct.pack("<Q", task_id))
    if archive.hexdigest() != original:
        raise ValueError("normalized archive digest mismatch")
    head = u32(code, 0)
    graphics = head & 31 in (1, 2) and (head >> 5) & 31 == 4
    start = 0x80 if graphics else 0
    if graphics and kind not in (6, 7):
        kind = ((head >> 10) & 15) - 1
        if not 0 <= kind < 5:
            raise ValueError("unsupported Ampere graphics stage")
    elif not graphics and kind not in (5, 6, 7):
        raise ValueError("unsupported Ampere compute/task/mesh stage")
    if length <= start or length % 16:
        raise ValueError("invalid original instruction extent")
    native = hashlib.sha256(b"NATIVE-AMPERE-SOURCE-1")
    for part in (control, code):
        native.update(struct.pack("<Q", len(part)))
        native.update(part)
    return dict(stage=kind, start=start, code=code[:length], native=native,
                declared_control=control, declared_gpu_bytes=code,
                task_id=task_id)


def original_stats(record):
    start, code = record["start"], record["code"]
    loads = stores = branches = bars = fences = hmma = global_probes = 0
    for lo, _, hi, _ in struct.iter_unpack("<4I", code[start:]):
        op = lo & 0xfff
        if op in (0x381, 0x981, 0x386, 0x986):
            if (hi >> 13) & 15 == 5:
                loads += op in (0x381, 0x981)
                stores += op in (0x386, 0x986)
            kind = (hi >> 9) & 7
            # Potential sites include the vector fast path and all scalar
            # fallbacks. These are neither executed searches nor loop counts.
            global_probes += 1 + (1 << (kind - 4)) if kind in (5, 6) else 1
        branches += op in (0x944, 0x947)
        bars += op == 0xb1d
        fences += op in (0x992, 0x9ab, 0x91a, 0x9af)
        hmma += op == 0x23c
    return dict(guest_slots=(len(code) - start) // 16, order5_loads=loads,
                order5_stores=stores, branch_encodings=branches, workgroup_bar_encodings=bars,
                fence_encodings=fences, hmma_encodings=hmma, potential_ldg_stg_probes=global_probes)


def origin_link(root, native):
    data = checked(root / "native-direct" / (native + ".origin"), b"TKNDIR02", 104)
    if len(data) != 104 or data[8:40].hex() != native:
        raise ValueError("native origin extent/identity mismatch")
    return data[40:72].hex(), data[72:104].hex() if any(data[72:104]) else None


def validate_native(record, native, task):
    if bool(task) != bool(record["task_id"]):
        raise ValueError("archive/native paired task mismatch")
    digest = record["native"].copy()
    if task:
        digest.update(bytes.fromhex(task))
        digest.update(struct.pack("<Q", record["task_id"]))
    if digest.hexdigest() != native:
        raise ValueError("normalized native source digest mismatch")


def graphics_source(root, request):
    data = bounded(root / "native-graphics-requests" / (request + ".request"), 1 << 20)
    if (len(data) <= 44 or data[:8] not in (
            b"TKNGFX01", b"TKNGFX02", b"TKNGFX03", b"TKNGFX04", b"TKNGFX05",
            b"TKNGFX06", b"TKNGFX07", b"TKNGFX08")
            or u32(data, 8) != REQUEST_ABI or sha(data).hex() != request):
        raise ValueError("unsupported graphics request or identity mismatch")
    return data[12:44].hex()


@lru_cache(maxsize=1)
def zstd():
    library = ctypes.CDLL("libzstd.so.1")
    function = library.ZSTD_decompress
    function.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_size_t]
    function.restype = ctypes.c_size_t
    return function


def artifact_payload(path, expected_sha=None):
    # All supported store versions share the authenticated envelope and prefix read
    # here: fingerprint, ABI, stage, SPIR-V and the first Interface field (flow).
    # Version 2 adds first_instance_constant later in Interface, which this
    # diagnostic reader deliberately does not interpret or admit at runtime.
    # Version 3 adds width-specific FMA requirements after that same prefix.
    # See shader/src/native/{artifact_store,artifact_codec}.rs.
    data = checked(path, (b"TKNSPV01", b"TKNSPV02", b"TKNSPV03"), 49, expected_sha)
    if data[8:40].hex() != path.stem:
        raise ValueError("artifact key does not match filename")
    size = struct.unpack_from("<Q", data, 40)[0]
    if not 62 <= size <= MAX_RECORD:
        raise ValueError("invalid artifact payload extent")
    compressed = data[48:].tobytes()
    output = ctypes.create_string_buffer(size)
    if zstd()(output, size, compressed, len(compressed)) != size:
        raise ValueError("artifact payload decompression failed")
    payload = memoryview(output).cast("B")
    abi, stage, words = struct.unpack_from("<IBI", payload, 32)
    end = 41 + words * 4
    if abi not in (1, 2) or stage >= len(STAGES) or end >= len(payload):
        raise ValueError("unsupported artifact ABI/stage or SPIR-V extent")
    spirv = payload[41:end]
    if (words < 5 or u32(spirv, 0) != 0x07230203 or
            not 0x00010000 <= u32(spirv, 4) <= 0x00010600 or
            u32(spirv, 4) & 0xff or not u32(spirv, 12) or u32(spirv, 16)):
        raise ValueError("unsupported SPIR-V header")
    digest = hashlib.sha256(spirv)
    digest.update(struct.pack("<II", abi, stage))
    if digest.digest() != payload[:32]:
        raise ValueError("SPIR-V content fingerprint mismatch")
    if payload[end] >= len(FLOWS):
        raise ValueError("unsupported control-flow tag")
    return payload, stage, spirv, end


def spirv_stats(path, fingerprint, expected_sha=None, other_product_ok=False):
    payload, stage, spirv, end = artifact_payload(path, expected_sha)
    if payload[:32].hex() != fingerprint:
        if other_product_ok:
            return None
        raise ValueError("SPIR-V fingerprint does not match joined receipt")
    n = len(spirv)
    at, count, blocks, phis, loops, switches = 20, 0, 0, 0, 0, 0
    controls, barriers, constants = Counter(), Counter(), {}
    visible, available = Counter(), Counter()
    memory_model = None
    while at < n:
        word = u32(spirv, at)
        size, op = word >> 16, word & 65535
        if size == 0 or at + 4 * size > n:
            raise ValueError("SPIR-V instruction extent")
        count += 1
        blocks += op == 248
        phis += op == 245
        loops += op == 246
        switches += op == 251
        if op == 14 and size == 3:  # OpMemoryModel
            memory_model = u32(spirv, at + 8)
        elif op == 43 and size == 4:  # OpConstant (scope operands are integer IDs)
            constants[u32(spirv, at + 8)] = u32(spirv, at + 12)
        elif op in (224, 225):
            if size != (4 if op == 224 else 3):
                raise ValueError("SPIR-V barrier operand extent")
            (controls if op == 224 else barriers)[u32(spirv, at + 4)] += 1
        elif (op == 61 and size >= 5) or (op == 62 and size >= 4):
            operand = 4 if op == 61 else 3
            mask = u32(spirv, at + operand * 4)
            # MemoryAccess extra operands follow bit order; Aligned carries a
            # literal before the MakePointerAvailable/Visible scope IDs.
            flag = 16 if op == 61 else 8
            if mask & flag:
                scope = operand + 1 + bool(mask & 2) + (op == 61 and bool(mask & 8))
                if scope >= size:
                    raise ValueError("SPIR-V pointer scope operand extent")
                (visible if op == 61 else available)[u32(spirv, at + scope * 4)] += 1
        at += size * 4
    return dict(stage=stage, control_flow=FLOWS[payload[end]], spirv_words=n // 4,
                memory_model={1: "GLSL450", 3: "Vulkan"}.get(memory_model, memory_model),
                spirv_instructions=count, blocks=blocks, phis=phis, switches=switches,
                loops=loops, control_barriers=sum(controls.values()),
                workgroup_control_barriers=sum(v for k, v in controls.items() if constants.get(k) == 2),
                subgroup_control_barriers=sum(v for k, v in controls.items() if constants.get(k) == 3),
                memory_barriers=sum(barriers.values()),
                workgroup_memory_barriers=sum(v for k, v in barriers.items() if constants.get(k) == 2),
                make_pointer_visible_loads=sum(visible.values()),
                make_pointer_available_stores=sum(available.values()),
                workgroup_pointer_visible_loads=sum(v for k, v in visible.items() if constants.get(k) == 2),
                workgroup_pointer_available_stores=sum(v for k, v in available.items() if constants.get(k) == 2))
