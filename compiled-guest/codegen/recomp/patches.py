"""Code patch table for the generator: guest instructions replaced in the lifted C, switchable at run time.

Lifted code cannot be byte-patched when the game runs, so a patch is applied when the C is generated. A patch file
(gen.py --patches) uses the following records; `#` starts a comment, fields are separated by whitespace:

  set  <name> <env> <default>               a patch set: a run-time switch <env>=0/1, <default> when it is unset
  site <set> <module> <address> <original> <replacement> [<replacement> ...]
  scene <set> <byte-offset>                integer width/height pair in the patch page
  scene_projection <set> <module> <entry> <site> <original> <manager-reg> <index-reg> <view-reg> <kind-reg> <first-projection-vreg> <view-count> <count-offset> <table-offset> <view-stride> <flags-offset> <kind-pointer-offset> <kind-offset> <projection-offset>

  spin <module> <head> <back-edge> [<back-edge> ...]

  build <module> <build-id>
  image <module> <address> <original> <replacement>
  text <module> <end-offset>

An `image` word is unconditional: it changes discovery and lifting as well as the loaded image (including literal
data). Use it for injected guest routines whose control flow cannot be represented by a switchable `site`.
Every image-patched module requires an exact `build` guard; all words are checked before any are changed.
The generated runtime records check the loaded originals again before writing. Addresses and words belong in
private patch files, not in the publishable generator.
`text` extends discovery into zero-filled padding before .rodata for an injected routine; its module also needs a
build guard. It never changes module layout or promotes existing nonzero data to instructions.

<address> is a module offset (hex), <original> the instruction word the module has there (checked; a mismatch stops
the generator), each <replacement> an instruction word (hex) or `@page:x<n>`, which is `adrp x<n>, <patch page>`
encoded for the site's address. The patch page is the first 4 KiB page after main's image (layout.py leaves the rest
of the 2 MiB-aligned module slot free); the runtime commits it and owns its contents. Words in use, by byte offset:
+0..15 the frame-rate step (runtime/frame_rate.c), +16..55 the output, swapchain and scene sizes
(runtime/resolution.c res_init), +56..59 the camera's aspect ratio (runtime/resolution.c res_init, set aspect), +60..63
the field-of-view factor (runtime/resolution.c res_fov_live, set fov). A new
set takes words outside these.

The replacement words are lifted at the site's address in place of the original instruction, and the generated C reads
`if (rt_patch_on[<set>]) { replacement } else { original }`: one byte load and a branch per executed site. Replacement
words must not branch except a final `bl` (lifted with the site's return address); the original must not be a branch
other than `bl`. So the function's control flow, labels and jump tables are the original's. The generator writes
patches.h (set names, switches, the page address) next to layout.h for the runtime.

A `spin` line names a spin wait found by tools/spin_waits.py: a loop with head <head> that only another thread can end,
and the direct branches back to it (module offsets). Each back-edge (checked: a b, b.cond, cbz / cbnz or tbz / tbnz to
<head>) is lifted as `rt_spin_gate(c, <head>); goto <head>`, which keeps every register and only adds time
(runtime/kernel.c kern_spin_gate).
"""
from pathlib import Path
import hashlib
import json

PAGE = 0x1000


class PatchError(ValueError):
    pass


def adrp(pc, target, rd):
    imm = (target >> 12) - (pc >> 12)
    if not -(1 << 20) <= imm < (1 << 20):
        raise PatchError(f'{pc:#x}: patch page {target:#x} out of ADRP range')
    imm &= 0x1FFFFF
    return 0x90000000 | (imm & 3) << 29 | (imm >> 2) << 5 | rd


class Table:
    """sets: [(name, env, default)]; sites: {module: {offset: (set index, [word | ('page', reg)], original)}}; page."""

    def __init__(self, sets=(), sites=None, page=0, spins=None, builds=None, images=None, bases=None, text_ends=None, scene=None, scene_projections=None):
        self.sets = list(sets)
        self.sites = sites or {}
        self.page = page
        self.spins = spins or {}   # {module: {back-edge offset: head offset}}
        self.builds = builds or {}
        self.images = images or {}  # {module: {offset: (original, replacement)}}
        self.bases = bases or {}
        self.text_ends = text_ends or {}
        self.scene = scene
        self.scene_projections = scene_projections or {}

    def projections_for(self, name, base):
        return {base + entry: (set_index, base + site, *fields)
                for entry, (set_index, site, _, *fields) in self.scene_projections.get(name, {}).items()}

    def apply_image(self, mod, name):
        """After check(), replace the generator's image and text view before discovery or lifting."""
        records = self.images.get(name, {})
        if not records and name not in self.text_ends:
            return
        image = bytearray(mod.image)
        for off, (_, replacement) in records.items():
            image[off:off + 4] = replacement.to_bytes(4, 'little')
        mod.image = bytes(image)
        mod.hi = mod.base + self.text_ends.get(name, mod.hi - mod.base)
        # Keep the text view on the same immutable bytes as literal and jump-table reads.
        mod.refresh_words()
        mod._cache.clear()

    def spins_for(self, name, base):
        """{absolute back-edge address: absolute head address}."""
        return {base + b: base + h for b, h in self.spins.get(name, {}).items()}

    def for_module(self, name, base):
        """{absolute address: (set index, [words])} with @page resolved."""
        out = {}
        for off, (k, repl, _) in self.sites.get(name, {}).items():
            a = base + off
            out[a] = (k, [adrp(a, self.page, w[1]) if isinstance(w, tuple) else w for w in repl])
        return out


def load(path, mods):
    """Table from a patch file; mods is layout() output [(name, base, size)]."""
    sets, index, sites, spins, builds, images, text_ends = [], {}, {}, {}, {}, {}, {}
    scene = None
    scene_projections = {}
    bases = {n: (b, s) for n, b, s in mods}
    for no, raw in enumerate(Path(path).read_text().splitlines(), 1):
        f = raw.split('#', 1)[0].split()
        if not f:
            continue
        where = f'{path}:{no}'
        if f[0] == 'build' and len(f) == 3:
            if f[1] not in bases or f[1] in builds:
                raise PatchError(f'{where}: unknown or duplicate build module {f[1]}')
            value = bytes.fromhex(f[2])
            if not value or len(value) > 32:
                raise PatchError(f'{where}: invalid NSO build id')
            builds[f[1]] = value.hex()
        elif f[0] == 'text' and len(f) == 3:
            if f[1] not in bases or f[1] in text_ends:
                raise PatchError(f'{where}: unknown or duplicate text module {f[1]}')
            text_ends[f[1]] = int(f[2], 16)
        elif f[0] == 'image' and len(f) == 5:
            if f[1] not in bases:
                raise PatchError(f'{where}: module {f[1]} not in the layout')
            off, orig, repl = (int(w, 16) for w in f[2:])
            if off < 0 or off % 4 or not 0 <= orig <= 0xFFFFFFFF or not 0 <= repl <= 0xFFFFFFFF:
                raise PatchError(f'{where}: image patch needs an aligned offset and 32-bit words')
            records = images.setdefault(f[1], {})
            if off in records:
                raise PatchError(f'{where}: {f[1]}+{off:#x} patched twice')
            records[off] = (orig, repl)
        elif f[0] == 'set' and len(f) == 4:
            if f[1] in index:
                raise PatchError(f'{where}: set {f[1]} defined twice')
            index[f[1]] = len(sets)
            sets.append((f[1], f[2], int(f[3])))
        elif f[0] == 'scene' and len(f) == 3:
            offset = int(f[2], 0)
            if scene is not None or f[1] not in index or offset % 4 or not 0 <= offset <= PAGE - 8:
                raise PatchError(f'{where}: scene needs one known set and an aligned in-page integer pair')
            scene = (index[f[1]], offset)
        elif f[0] == 'scene_projection' and len(f) == 19:
            if f[1] not in index or f[2] not in bases:
                raise PatchError(f'{where}: unknown projection set or module')
            entry, site, original = (int(v, 16) for v in f[3:6])
            regs = tuple(int(v) for v in f[6:11])
            layout = tuple(int(v, 0) for v in f[11:])
            view_count, count, views, stride, flags, kind_ptr, kind, projection = layout
            if (entry < 0 or site < entry or (entry | site) & 3
                    or not 0 <= original <= 0xffffffff or any(not 0 <= r <= 30 for r in regs[:4])
                    or not 0 <= regs[4] <= 28 or not 2 <= view_count <= 128
                    or not 112 <= stride <= 4096
                    or any(not 0 <= off < 4096 for off in layout[1:])
                    or flags >= stride or kind_ptr + 8 > stride or projection + 64 > stride):
                raise PatchError(f'{where}: invalid scene projection contract')
            mod = scene_projections.setdefault(f[2], {})
            if mod:
                raise PatchError(f'{where}: one scene projection owner per module')
            mod[entry] = (index[f[1]], site, original, *regs, *layout)
        elif f[0] == 'site' and len(f) >= 6:
            if f[1] not in index:
                raise PatchError(f'{where}: unknown set {f[1]}')
            if f[2] not in bases:
                raise PatchError(f'{where}: module {f[2]} not in the layout')
            off, orig = int(f[3], 16), int(f[4], 16)
            repl = []
            for w in f[5:]:
                if w.startswith('@page:x'):
                    repl.append(('page', int(w[7:])))
                else:
                    repl.append(int(w, 16))
            mod = sites.setdefault(f[2], {})
            if off in mod:
                raise PatchError(f'{where}: {f[2]}+{off:#x} patched twice')
            mod[off] = (index[f[1]], repl, orig)
        elif f[0] == 'spin' and len(f) >= 4:
            if f[1] not in bases:
                raise PatchError(f'{where}: module {f[1]} not in the layout')
            mod, head = spins.setdefault(f[1], {}), int(f[2], 16)
            for b in f[3:]:
                b = int(b, 16)
                if b in mod:
                    raise PatchError(f'{where}: {f[1]}+{b:#x} is a back-edge twice')
                mod[b] = head
        else:
            raise PatchError(f'{where}: cannot parse {raw!r}')
    base, size = bases['main'][0], bases['main'][1]
    page = (base + size + PAGE - 1) & ~(PAGE - 1)
    nxt = min((b for _, b, _ in mods if b > base), default=None)
    if nxt is not None and page + PAGE > nxt:
        raise PatchError(f'no room for the patch page after main ({page:#x})')
    for name in images.keys() | text_ends.keys():
        records = images.get(name, {})
        if name not in builds:
            raise PatchError(f'{path}: image patches for {name} require a build guard')
        if records.keys() & (sites.get(name, {}).keys() | spins.get(name, {}).keys()):
            raise PatchError(f'{path}: image patches conflict with sites or spins in {name}')
    for name, records in scene_projections.items():
        if name not in builds:
            raise PatchError(f'{path}: projection site in {name} needs an exact build guard')
        for _, site, *_ in records.values():
            if any(site in rows.get(name, {}) for rows in (sites, images, spins)):
                raise PatchError(f'{path}: conflicting projection annotation in {name}')
    return Table(sets, sites, page, spins, builds, images, bases, text_ends, scene, scene_projections)


def check(table, mod, name):
    """Stops on a site whose original word differs from the module's."""
    want_build = table.builds.get(name)
    if want_build is not None and mod.nso.build_id.lower() != want_build:
        raise PatchError(f'{name}: build id {mod.nso.build_id} does not match {want_build}')
    for entry, (_, site, original, *_) in table.scene_projections.get(name, {}).items():
        if not mod.in_text(mod.base + entry) or not mod.in_text(mod.base + site) or mod.word(mod.base + site) != original:
            raise PatchError(f'{name}+{site:#x}: original projection instruction/owner mismatch')
    if name in table.text_ends:
        end = table.text_ends[name]
        old = mod.nso.text[0] + mod.nso.text[1]
        if end % 4 or not old < end <= mod.nso.rodata[0] or any(mod.image[old:end]):
            raise PatchError(f'{name}: text extension is not aligned zero padding before .rodata')
    for off, (want, _) in table.images.get(name, {}).items():
        if not mod.in_image(mod.base + off, 4):
            raise PatchError(f'{name}+{off:#x}: image patch outside module')
        have = mod.read(mod.base + off, 4)
        if have != want:
            raise PatchError(f'{name}+{off:#x}: module has {have:08x}, the patch expects {want:08x}')
    for off, (_, _, want) in table.sites.get(name, {}).items():
        a = mod.base + off
        if not mod.in_text(a):
            raise PatchError(f'{name}+{off:#x}: patch site outside .text')
        have = mod.word(a)
        if have != want:
            raise PatchError(f'{name}+{off:#x}: module has {have:08x}, the patch expects {want:08x}')
    for b, head in table.spins.get(name, {}).items():
        a = mod.base + b
        if not mod.in_text(a) or branch_target(mod.word(a), a) != mod.base + head:
            raise PatchError(f'{name}+{b:#x}: not a direct branch to the spin wait head {name}+{head:#x}')


def branch_target(w, a):
    """Target of the direct branch w at a (b, b.cond, cbz / cbnz, tbz / tbnz), or None."""
    if w >> 26 == 0x05:
        return a + ((((w & 0x3FFFFFF) ^ 0x2000000) - 0x2000000) << 2)
    if w & 0xFF000010 == 0x54000000 or w & 0x7E000000 == 0x34000000:
        return a + ((((w >> 5) & 0x7FFFF) ^ 0x40000) - 0x40000 << 2)
    if w & 0x7E000000 == 0x36000000:
        return a + ((((w >> 5) & 0x3FFF) ^ 0x2000) - 0x2000 << 2)
    return None


def header_text(table, marker):
    lifted = {'sites': table.sites, 'spins': table.spins,
              'text_ends': table.text_ends, 'builds': table.builds}
    if table.scene_projections:
        lifted['scene_projections'] = table.scene_projections
    alternatives = json.dumps(lifted, sort_keys=True, separators=(',', ':')).encode()
    fingerprint = hashlib.sha256(alternatives).hexdigest()
    scene_set, scene_offset = table.scene if table.scene is not None else (0xFFFFFFFF, 0)
    lines = [f'// {marker}: code patch sets, generated by recomp/gen.py --patches. Do not edit or commit.',
             f'// Lifted alternatives SHA256: {fingerprint}',
             '#pragma once', '', f'#define RT_PATCH_COUNT {len(table.sets)}',
             f'#define RT_PATCH_PAGE {table.page:#x}ull',
             f'#define RT_PATCH_SCENE_SET {scene_set}u',
             f'#define RT_PATCH_SCENE_OFFSET {scene_offset}u',
             '// X(index, name, env switch, default)',
             '#define RT_PATCH_SETS(X) ' + ' '.join(f'X({i}, {n}, "{e}", {d})' for i, (n, e, d) in
                                                    enumerate(table.sets)), '']
    records = [(table.bases[name][0] + off, orig, repl)
               for name, words in table.images.items() for off, (orig, repl) in words.items()]
    lines += [f'#define RT_IMAGE_PATCH_COUNT {len(records)}',
              '// X(guest address, original word, replacement word)',
              '#define RT_IMAGE_PATCHES(X) ' + ' '.join(
                  f'X({a:#x}ull, {orig:#010x}u, {repl:#010x}u)' for a, orig, repl in records), '']
    return '\n'.join(lines)
