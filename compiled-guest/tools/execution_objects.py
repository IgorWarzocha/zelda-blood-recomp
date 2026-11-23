"""Reuse explicitly trusted, frozen guest-code objects, never bridge objects."""
import hashlib
import json
from pathlib import Path
import subprocess

BRIDGE_OBJECTS = {'island_c.o', 'execution_c.o', 'services_c.o', 'fiber_c.o',
                  'fiber_S.o', 'jump_S.o', 'native_entry_S.o', 'tables_c.o',
                  'fp_lane_probe_c.o'}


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
    # AGENTS.md files are repository instructions, not execution inputs. Keep
    # their changes explicit in the new receipt without changing the original
    # revision or accepting a change to any compiler/layout/helper source.
    # Disable rename detection so moving an execution file to a documentation
    # name cannot hide its original deletion. New source files count too.
    changed = subprocess.check_output(
        ['git', 'diff', '--name-only', '-z', '--no-renames', revision, '--',
         *boundaries], cwd=repo).decode().split(chr(0))
    untracked = subprocess.check_output(
        ['git', 'ls-files', '--others', '--exclude-standard', '-z', '--',
         *boundaries], cwd=repo).decode().split(chr(0))
    changed = sorted(set(path for path in changed + untracked if path))
    documentation = [path for path in changed if Path(path).name == 'AGENTS.md']
    execution = [path for path in changed if path not in documentation]
    if execution:
        raise ValueError('execution object source dependencies changed: ' +
                         ', '.join(execution))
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
            'tables_sha256': hashlib.sha256(table_source.encode()).hexdigest(),
            'ignored_documentation': documentation}
    (work / 'execution-plan.json').write_text(json.dumps(plan, indent=2) + '\n')
    print(f'reusing {len(objects)} trusted frozen execution objects at {revision}', flush=True)
    return objects
