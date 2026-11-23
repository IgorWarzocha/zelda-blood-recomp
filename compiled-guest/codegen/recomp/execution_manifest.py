"""Transport original checked execution metadata, without emitting guest C."""

import hashlib
import json
import sys

import numpy as np

import jumptables
import patches
from module import Module


# Workload nominations are only policy; the original unwind extent and the
# Rust compiler's complete pre-existing fragment graph prove every candidate.
PROCEDURE_STARTS = {
    ('main', 'ca344998b12a1b9c98444162dde46f9f6a53326e6107434bc42dfae2bc4a5eb4'): (
        0xf02e0,  # zstd's original sequence decoder, reached during Forest streaming
    ),
}


def original_procedures(mod, entries):
    candidates = []
    for offset in PROCEDURE_STARTS.get((mod.name, mod.nso.sha256), ()):
        entry = mod.base + offset
        first = int(entries.searchsorted(entry))
        if first == len(entries) or int(entries[first]) != entry:
            raise ValueError(f'{mod.name}: nominated procedure has no public entry {entry:#x}')
        end = mod.eh_frame_extent(entry)
        if end is None or int(entries.searchsorted(end)) - first < 2:
            raise ValueError(f'{mod.name}: original procedure extent not proved at {entry:#x}')
        candidates.append(dict(entry=entry, end=end))
    return dict(procedures=candidates) if candidates else {}


def branches(mod, entries):
    """Preserve the original discovery's indirect and nonlocal entry rules."""
    words = mod.words
    relative_calls = np.flatnonzero((words & 0xfc000000) == 0x94000000)
    # Include authenticated register branches; decode every selected candidate
    # through the original target recognizer before nominating a boundary.
    register_branches = np.flatnonzero((words & 0xfe000000) == 0xd6000000)
    tables, local, calls, jumps = [], [], [], []
    starts = set(entries.tolist())
    setjmps = mod.setjmp_targets(starts)
    if setjmps:
        offsets = (words[relative_calls] & 0x03ffffff).astype(np.int64)
        offsets = ((offsets ^ 0x02000000) - 0x02000000) * 4
        call_pcs = relative_calls * 4 + mod.lo
        targets = call_pcs + offsets
        chosen = np.isin(targets, list(setjmps)) & (call_pcs >= entries[0])
        for pc, target in zip(call_pcs[chosen].tolist(), targets[chosen].tolist()):
            calls.append({'pc': pc, 'target': target})
    pcs = register_branches * 4 + mod.lo
    owners = np.searchsorted(entries, pcs, side='right') - 1
    for pc, owner in zip(pcs.tolist(), owners.tolist()):
        if owner < 0 or mod.lift(pc).kind != 'br':
            continue
        lo = int(entries[owner])
        hi = int(entries[owner + 1]) if owner + 1 < len(entries) else int(mod.hi)
        # Match the original occurrence's route precedence: nonlocal jumps
        # take priority over computed targets, including a table candidate.
        if mod.in_longjmp(pc):
            jumps.append(pc)
        elif targets := jumptables.resolve(mod, pc, lo, hi):
            tables.append({'pc': pc, 'targets': sorted(targets)})
        elif jumptables.is_computed(mod, pc, lo):
            local.append({'pc': pc, 'lo': lo, 'hi': hi})
    return dict(jump_tables=tables, local_indirect=local,
                setjmp_calls=calls, longjmp_branches=jumps)


PROJECTION_FIELDS = (
    'set', 'pc', 'manager_register', 'index_register', 'view_register',
    'kind_register', 'vector_register', 'view_count', 'count_offset',
    'views_offset', 'view_stride', 'flags_offset', 'kind_pointer_offset',
    'kind_offset', 'projection_offset',
)


def patch_metadata(table, modules):
    image, sites, spins, projections = [], [], [], []
    for mod in modules:
        name, base = mod['name'], mod['base']
        for offset, (original, replacement) in sorted(table.images.get(name, {}).items()):
            image.append(dict(pc=base + offset, original=original, replacement=replacement))
        for pc, (index, words) in sorted(table.for_module(name, base).items()):
            sites.append(dict(pc=pc, set=index, original=table.sites[name][pc - base][2],
                              replacements=words))
        for pc, head in sorted(table.spins_for(name, base).items()):
            spins.append(dict(pc=pc, head=head))
        for entry, values in sorted(table.projections_for(name, base).items()):
            projection = dict(zip(PROJECTION_FIELDS, values, strict=True))
            projection['entry'] = entry
            projection['original'] = table.scene_projections[name][entry - base][2]
            projections.append(projection)
    return dict(
        image=image, sites=sites, spins=spins, projections=projections,
        sets=[dict(name=name, env=env, default_on=bool(default))
              for name, env, default in table.sets],
        page=table.page,
        scene=dict(zip(('set', 'offset'), table.scene, strict=True)) if table.scene else None,
    )


def write(exefs, out, layout, selected, table, discover, publish):
    selected = set(selected)
    modules = []
    for name, base, size in layout:
        if name not in selected:
            continue
        mod = Module(name, exefs / name, base, digest=True)
        if mod.nso.size != size:
            raise ValueError(f'{name}: executable image changed after layout')
        patches.check(table, mod, name)
        table.apply_image(mod, name)
        starts, _ = discover(mod)
        entries = starts * 4 + mod.lo
        if not len(entries):
            raise ValueError(f'{name}: no declared guest entry points')
        start, end = int(mod.lo), int(mod.hi)
        text = memoryview(mod.image)[start - base:end - base]
        modules.append(dict(
            name=name, base=base, size=size, text=[start, end],
            sha256=mod.nso.sha256, patched_text_sha256=hashlib.sha256(text).hexdigest(),
            entries=entries.tolist(), **branches(mod, entries), **original_procedures(mod, entries),
        ))
        print(f'{name}: {len(entries)} declared execution entries', file=sys.stderr, flush=True)
    if {m['name'] for m in modules} != selected:
        raise ValueError('execution manifest omitted a requested module')
    artifact = {'schema': 1, 'modules': modules, **patch_metadata(table, modules)}
    out.mkdir(parents=True, exist_ok=True)
    publish(out / 'execution.json', json.dumps(artifact, separators=(',', ':')) + '\n')
