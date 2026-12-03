"""Readers for the native shader cache's diagnostic evidence records."""

from contextlib import closing
import hashlib
import re
import sqlite3
import struct
import subprocess


def sha(data):
    return hashlib.sha256(data).digest()


def key(text):
    if not isinstance(text, str) or not re.fullmatch(r"[0-9a-f]{64}", text):
        raise ValueError(f"expected full native shader key, got {text!r}")
    return text


def checked(path, magic):
    return checked_bytes(path, path.read_bytes(), magic)


def checked_bytes(path, data, magic):
    if len(data) < 40 or data[:8] != magic or sha(data[:-32]) != data[-32:]:
        raise ValueError(f"{path}: invalid {magic.decode()} record or checksum")
    return data[:-32]


def rgb_recipes(root, requests, location):
    """Retained recipes are a selection filter, not proof a draw executed."""
    found = {}
    for path in sorted((root / "nvn-device-graphics").glob("*.pipeline")):
        data = path.read_bytes()
        if data[:8] not in (b"NVNGPS01", b"NVNGPS02", b"NVNGPS03", b"NVNGPS04", b"NVNGPS05", b"NVNGPS06"):
            continue
        count = struct.unpack_from("<I", data, 40)[0]
        at = 44 + count * 32
        if not 1 <= count <= 8 or len(data) < at + 96:
            raise ValueError(f"{path}: invalid graphics recipe lengths")
        used = {data[i:i + 32].hex() for i in range(44, at, 32)} & requests
        if not used:
            continue
        if sha(data[40:]) != data[8:40]:
            raise ValueError(f"{path}: invalid graphics recipe checksum")
        # Channel mask follows topology, mesh, samples, negative, mask,
        # coverage, eight blend words (u64), and color control.
        mask = struct.unpack_from("<I", data, at + 92)[0]
        if (mask >> (location * 4)) & 7 == 7:
            for request in used:
                found.setdefault(request, []).append(path.name)
    return found


def command(args, data):
    result = subprocess.run(args, input=data, capture_output=True)
    if result.returncode:
        raise ValueError(f"{args[0]}: {result.stderr.decode(errors='replace').strip()}")
    return result.stdout


def fragment_artifact(root, canonical):
    path = root / "native-artifacts" / (key(canonical) + ".spv-cache")
    db = root / "native-products.sqlite"
    raw = None
    if not path.exists() and db.is_file():
        with closing(sqlite3.connect(f"{db.resolve().as_uri()}?mode=ro", uri=True)) as source:
            row = source.execute(
                "SELECT CASE WHEN length(payload)<=67108864 THEN payload END "
                "FROM products WHERE kind=0 AND digest=?", (bytes.fromhex(canonical),)
            ).fetchone()
            if row is not None:
                if not isinstance(row[0], bytes):
                    raise ValueError(f"{db}:{canonical}: invalid artifact extent")
                raw = row[0]
    data = checked(path, b"TKNSPV03") if raw is None else checked_bytes(f"{db}:{canonical}", raw, b"TKNSPV03")
    if data[8:40].hex() != canonical:
        raise ValueError(f"{path}: canonical key mismatch")
    size = struct.unpack_from("<Q", data, 40)[0]
    payload = command(["zstd", "-dcq"], data[48:])
    if len(payload) != size or len(payload) < 41 or payload[36] != 4:
        raise ValueError(f"{path}: expected a fragment artifact")
    words = struct.unpack_from("<I", payload, 37)[0]
    end = 41 + 4 * words
    spirv = payload[41:end]
    fp = fingerprint(spirv, payload[32:36])
    if end > len(payload) or fp != payload[:32]:
        raise ValueError(f"{path}: invalid fragment module or fingerprint")
    return spirv, payload[32:37], payload[end:], fp.hex()


def fingerprint(spirv, abi):
    return sha(spirv + abi + struct.pack("<I", 4))


def encode_fragment(canonical, spirv, abi_stage, metadata):
    fp = fingerprint(spirv, abi_stage[:4])
    payload = fp + abi_stage + struct.pack("<I", len(spirv) // 4) + spirv + metadata
    data = (
        b"TKNSPV03" + bytes.fromhex(canonical) + struct.pack("<Q", len(payload))
        + command(["zstd", "-1cq"], payload)
    )
    return data + sha(data), fp.hex()
