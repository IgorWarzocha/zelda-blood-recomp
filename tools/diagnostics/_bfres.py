"""BFRES 10 shape-owned geometry and material declarations, not draw state."""

import struct


EXTERNAL_STRINGS = "Shader/ExternalBinaryString.bfres.zs"


class _Reader:
    def __init__(self, data, external=None):
        self.data = data
        self.external = {} if external is None else external
        if (data[:4] != b"FRES" or data[12:14] != b"\xff\xfe"
                or self.u16(10) != 10 or self.u32(0x1C) != len(data)):
            raise ValueError("expected little-endian BFRES 10")

    def unpack(self, fmt, at):
        return struct.unpack_from("<" + fmt, self.data, at)

    def u8(self, at):
        return self.data[at]

    def u16(self, at):
        return self.unpack("H", at)[0]

    def u32(self, at):
        return self.unpack("I", at)[0]

    def ptr(self, at):
        return self.unpack("Q", at)[0]

    def span(self, at, size):
        if (size and not at) or at + size > len(self.data):
            raise ValueError(f"BFRES extent outside asset: {at:#x}+{size:#x}")
        return self.data[at:at + size]

    def magic(self, at, tag):
        if self.span(at, len(tag)) != tag:
            raise ValueError(f"expected {tag.decode()} at {at:#x}")

    def string(self, token):
        if not token:
            return None
        if token in self.external:
            return self.external[token]
        if token >= len(self.data):
            raise ValueError(f"unresolved BFRES string token {token:#x}")
        size = self.u16(token)
        text = self.span(token + 2, size + 1)
        if text[-1] != 0:
            raise ValueError(f"invalid BFRES string at {token:#x}")
        return text[:-1].decode()

    def name(self, at):
        return self.string(self.ptr(at))

    def dictionary(self, at):
        if not at:
            return []
        if self.u32(at):
            raise ValueError("invalid BFRES dictionary")
        count = self.u32(at + 4)
        self.span(at + 8, (count + 1) * 16)
        return [self.name(at + 32 + 16 * i) for i in range(count)]


def external_strings(data):
    r = _Reader(data)
    names = r.dictionary(r.ptr(0xC0))
    keys = r.unpack(f"{len(names)}Q", r.ptr(0xB8))
    if len(set(keys)) != len(names):
        raise ValueError("duplicate external BFRES string token")
    return dict(zip(keys, names))


def _render_info(r, reflection, material):
    records = r.ptr(reflection + 0x10)
    values, counts, offsets = r.unpack("3Q", material + 0x40)
    count = r.u16(reflection + 0x48)
    out = {}
    for i in range(count):
        record = records + i * 16
        name = r.name(record)
        kind = r.u8(record + 8)
        length = r.u16(counts + i * 2)
        offset = values + r.u16(offsets + i * 2)
        if kind not in (0, 1, 2) or name in out:
            raise ValueError(f"invalid BFRES render info: {name}")
        items = r.unpack(f"{length}{'ifQ'[kind]}", offset)
        out[name] = [r.string(token) for token in items] if kind == 2 else items
    return out


def _options(r, reflection, variation):
    names = r.dictionary(r.ptr(reflection + 0x40))
    bool_count, count = r.unpack("2H", variation + 0x46)
    bits, strings, remap = r.unpack("3Q", variation + 0x28)
    if not bool_count <= count <= len(names):
        raise ValueError("invalid BFRES option counts")
    if remap:
        indices = r.unpack(f"{count}H", remap)
        inverse = r.unpack(f"{len(names)}h", remap + count * 2)
        if (len(set(indices)) != count or any(i >= len(names) for i in indices)
                or any(inverse[i] != j for j, i in enumerate(indices))
                or any(j != -1 and (not 0 <= j < count or indices[j] != i)
                       for i, j in enumerate(inverse))):
            raise ValueError("invalid BFRES option remap")
    else:
        if count != len(names):
            raise ValueError("incomplete BFRES option identity map")
        indices = range(count)
    flags = int.from_bytes(r.span(bits, (bool_count + 7) // 8), "little")
    values = [bool(flags & (1 << i)) for i in range(bool_count)]
    values += [r.name(strings + i * 8) for i in range(count - bool_count)]
    return {names[index]: value for index, value in zip(indices, values)}


def _material(r, at):
    r.magic(at, b"FMAT")
    variation = r.ptr(at + 0x10)
    r.span(variation, 0x50)
    reflection = r.ptr(variation)
    r.span(reflection, 0x58)
    return {
        "name": r.name(at + 8),
        "shader_archive": r.name(reflection),
        "shader_model": r.name(reflection + 8),
        "render_info": _render_info(r, reflection, at),
        "shader_options": _options(r, reflection, variation),
    }


def _shape(r, at, vertices, vertex_count, material_count):
    r.magic(at, b"FSHP")
    mat_index = r.u16(at + 0x52)
    vertex_index = r.u16(at + 0x56)
    vertex = r.ptr(at + 0x10)
    if (mat_index >= material_count or vertex_index >= vertex_count
            or vertex != vertices + vertex_index * 0x58):
        raise ValueError("BFRES shape/material/vertex ownership mismatch")
    flags = r.u32(at + 4)
    bounds = r.ptr(at + 0x38)
    sphere = r.ptr(at + 0x40)
    result = {
        "name": r.name(at + 8),
        "material_index": mat_index,
        "vertex_index": vertex_index,
        "flags": flags,
        "first_bounds_record": r.unpack("6f", bounds) if bounds else None,
        "first_sphere_record": r.unpack("4f", sphere) if sphere else None,
    }
    if flags & 0x10:
        mesh = r.ptr(at + 0x18)
        r.span(mesh, 0x45)
        info, offsets = r.unpack("2Q", mesh + 0x10)
        count = r.u8(mesh + 0x44)
        result["meshlet_buffers"] = [
            {"offset": r.ptr(offsets + i * 8),
             "descriptor_words": r.unpack("4I", info + i * 16)}
            for i in range(count)
        ]
    else:
        record = r.span(vertex, 0x58)
        if not any(record):
            result["vertex_buffer"] = None
            return result
        r.magic(vertex, b"FVTX")
        attrs = r.ptr(vertex + 8)
        result["vertex_buffer"] = {
            "vertex_count": r.u32(vertex + 0x50),
            "gpu_buffer_offset": r.u32(vertex + 0x48),
            "attributes": [
                {"name": r.name(a), "format": r.u32(a + 8),
                 "offset": r.u16(a + 12), "buffer_index": r.u8(a + 14)}
                for a in (attrs + i * 16 for i in range(r.u8(vertex + 0x4C)))
            ],
        }
    return result


def inspect_bfres(data, strings):
    """Return model records; indices in shapes refer to their model only."""
    r = _Reader(data, strings)
    count = r.u16(0xDC)
    models = r.ptr(0x28)
    r.span(models, count * 0x78)
    result = []
    for i in range(count):
        model = models + i * 0x78
        r.magic(model, b"FMDL")
        vertices, shapes = r.unpack("2Q", model + 0x20)
        materials = r.ptr(model + 0x38)
        nv, ns, nm = r.unpack("3H", model + 0x68)
        r.span(vertices, nv * 0x58)
        r.span(shapes, ns * 0x60)
        r.span(materials, nm * 0xB0)
        result.append({
            "name": r.name(model + 8),
            "shapes": [_shape(r, shapes + j * 0x60, vertices, nv, nm) for j in range(ns)],
            "materials": [_material(r, materials + j * 0xB0) for j in range(nm)],
        })
    return result
