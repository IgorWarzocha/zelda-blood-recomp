"""Read individual assets from Zelda's prepared RomFS extent index."""

import ctypes
import json
import os
from pathlib import Path
import struct
import subprocess


_ZSTD_MAGIC = b"\x28\xb5\x2f\xfd"
_ZSTD_DICT_MAGIC = b"\x37\xa4\x30\xec"


def sarc_members(data: bytes):
    """Yield named SARC members without extracting archive paths to disk."""
    if data[:4] != b"SARC" or data[6:8] not in (b"\xff\xfe", b"\xfe\xff"):
        raise ValueError("not a SARC archive")
    endian = "<" if data[6:8] == b"\xff\xfe" else ">"
    header_size = struct.unpack_from(endian + "H", data, 4)[0]
    file_size, payload = struct.unpack_from(endian + "II", data, 8)
    if not header_size <= payload <= file_size <= len(data):
        raise ValueError("invalid SARC extent")
    if data[header_size:header_size + 4] != b"SFAT":
        raise ValueError("missing SFAT")
    sfat_size, count = struct.unpack_from(endian + "HH", data, header_size + 4)
    nodes = header_size + sfat_size
    sfnt = nodes + count * 16
    if data[sfnt:sfnt + 4] != b"SFNT":
        raise ValueError("missing SFNT")
    names = sfnt + struct.unpack_from(endian + "H", data, sfnt + 4)[0]
    for i in range(count):
        name_hash, attr, start, end = struct.unpack_from(endian + "4I", data, nodes + 16 * i)
        if not start <= end <= file_size - payload:
            raise ValueError("invalid SARC member extent")
        if not attr >> 24:
            raise ValueError(f"unnamed SARC member (hash {name_hash:08x})")
        name = names + (attr & 0xFFFFFF) * 4
        terminator = data.find(b"\0", name, payload)
        if terminator < 0:
            raise ValueError("missing SARC member name")
        yield data[name:terminator].decode(), data[payload + start:payload + end]


def _decompress(data, dictionary=None):
    command = ["zstd", "-dc"]
    fd = None
    try:
        if dictionary is not None:
            fd = os.memfd_create("zelda-zstd-dictionary")
            if os.write(fd, dictionary) != len(dictionary):
                raise OSError("short write to dictionary memfd")
            command += ["-D", f"/proc/self/fd/{fd}"]
        result = subprocess.run(
            command, input=data, capture_output=True, pass_fds=() if fd is None else (fd,)
        )
        if result.returncode:
            raise ValueError(f"zstd: {result.stderr.decode(errors='replace').strip()}")
        return result.stdout
    finally:
        if fd is not None:
            os.close(fd)


class RomFS:
    """Indexed image reader with lazy loading of the game's ZsDic pack."""

    def __init__(self, index: Path, image: Path | None = None):
        index = Path(index)
        rows = json.loads(index.read_text())["files"]
        self._extents = {row["path"]: (row["offset"], row["size"]) for row in rows}
        if len(self._extents) != len(rows):
            raise ValueError(f"{index}: duplicate paths")
        self._dicts = None
        self._dict_id = None
        self._image = open(image if image is not None else index.with_name("romfs.bin"), "rb")

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def close(self):
        self._image.close()

    def paths(self, prefix=""):
        return (path for path in self._extents if path.startswith(prefix))

    def read_raw(self, path):
        offset, size = self._extents[path]
        self._image.seek(offset)
        data = self._image.read(size)
        if len(data) != size:
            raise ValueError(f"{path}: truncated RomFS extent")
        return data

    def read(self, path):
        data = self.read_raw(path)
        if not data.startswith(_ZSTD_MAGIC):
            if path.endswith(".zs"):
                raise ValueError(f"{path}: missing Zstandard frame")
            return data
        if self._dict_id is None:
            self._dict_id = ctypes.CDLL("libzstd.so.1").ZSTD_getDictID_fromFrame
            self._dict_id.argtypes = (ctypes.c_char_p, ctypes.c_size_t)
            self._dict_id.restype = ctypes.c_uint
        dictionary_id = self._dict_id(data, len(data))
        dictionary = None
        if dictionary_id:
            if self._dicts is None:
                self._dicts = {}
                pack = _decompress(self.read_raw("Pack/ZsDic.pack.zs"))
                for name, member in sarc_members(pack):
                    if member.startswith(_ZSTD_DICT_MAGIC):
                        key = struct.unpack_from("<I", member, 4)[0]
                        if key in self._dicts:
                            raise ValueError(f"{name}: duplicate Zstandard dictionary ID {key}")
                        self._dicts[key] = member
            dictionary = self._dicts.get(dictionary_id)
            if dictionary is None:
                raise ValueError(f"{path}: missing Zstandard dictionary ID {dictionary_id}")
        try:
            return _decompress(data, dictionary)
        except ValueError as exc:
            raise ValueError(f"{path}: {exc}") from exc
