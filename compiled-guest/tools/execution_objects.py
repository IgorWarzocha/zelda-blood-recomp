"""Reuse explicitly trusted, frozen guest-code objects, never bridge objects."""
import hashlib
import json
from pathlib import Path
import subprocess

BRIDGE_OBJECTS = {'island_c.o', 'execution_c.o', 'services_c.o', 'fiber_c.o',
                  'fiber_S.o', 'jump_S.o', 'native_entry_S.o', 'tables_c.o'}


def reuse(directory, revision, root, table_source, work):
    """The caller vouches for provenance, just as with --objects.

    The source revision is mandatory: code generators, Cpu layout and helper
    contracts must still match. The old link response preserves strong/weak
    routing; selecting objects from the original baseline tree would not.
    """
    if not revision:
        raise ValueError('execution object reuse requires --execution-revision')
    repo = root.parent
    revision = subprocess.check_output(
        ['git', 'rev-parse', '--verify', revision + '^{commit}'], cwd=repo,
        text=True).strip()
    boundaries = ['cpu', 'guest-fn', 'lifter', 'compiled-guest/native/include',
                  'compiled-guest/codegen', 'compiled-guest/tools/native_regions.py']
    subprocess.run(['git', 'diff', '--exit-code', revision, '--', *boundaries],
                   cwd=repo, check=True, stdout=subprocess.DEVNULL)
    # Descriptor version changes do not change guest instruction objects.
    old_tables = (directory / 'tables.c').read_text().replace(
        '3, sizeof(Cpu)', '4, sizeof(Cpu)')
    if old_tables != table_source:
        raise ValueError('frozen execution tables/layout/hashes differ')
    objects = [Path(json.loads(line)) for line in
               (directory / 'link.rsp').read_text().splitlines() if line.strip()]
    objects = [obj for obj in objects if obj.name not in BRIDGE_OBJECTS]
    if not objects or len(set(objects)) != len(objects):
        raise ValueError('invalid frozen execution object inventory')
    # Persist exact identities for the new link, including externally trusted
    # baseline objects. Reuse never silently picks up a rebuilt guest object.
    hashes = {str(obj): hashlib.sha256(obj.read_bytes()).hexdigest() for obj in objects}
    previous = directory / 'execution-plan.json'
    if previous.exists():
        plan = json.loads(previous.read_text())
        if plan['revision'] != revision or plan['objects'] != hashes:
            raise ValueError('frozen execution object identity changed')
    plan = {'revision': revision, 'objects': hashes,
            'tables_sha256': hashlib.sha256(table_source.encode()).hexdigest()}
    (work / 'execution-plan.json').write_text(json.dumps(plan, indent=2) + '\n')
    print(f'reusing {len(objects)} trusted frozen execution objects at {revision}', flush=True)
    return objects
