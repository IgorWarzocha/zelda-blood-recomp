"""Own admitted Rust-emitted guest objects independently of the ABI-only link."""
import asyncio
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess

from native_workers import worker_budget

SOURCE_MAP = b'ZCLIFPC\x01'
SOURCE_ROW_BYTES = 24
SOURCE_ROOT = Path(__file__).resolve().parents[2]


def digest(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def write_json(path, data):
    with path.open('x') as f:
        json.dump(data, f, indent=2)
        f.write('\n')


def source_identity():
    paths = [SOURCE_ROOT / path for path in ('Cargo.toml', 'Cargo.lock')]
    for crate in ('cpu', 'guest-fn', 'layout', 'lifter'):
        base = SOURCE_ROOT / crate
        paths.append(base / 'Cargo.toml')
        paths.extend(path for path in (base / 'src').rglob('*') if path.is_file())
    exact = hashlib.sha256()
    for path in sorted(paths):
        exact.update(os.fsencode(path.relative_to(SOURCE_ROOT)))
        exact.update(b'\0')
        exact.update(bytes.fromhex(digest(path)))
    return exact.hexdigest()


def emitted_identity(module, emitted):
    name = module['name']
    listing = emitted / f'{name}.entries'
    with listing.open() as entries:
        expected = (f'f_{pc:x}\n' for pc in module['entries'])
        if any(actual != want for actual, want in zip(entries, expected, strict=True)):
            raise ValueError(f'{name}: emitted entry inventory differs from original')
    source = emitted / f'{name}.native-pcmap'
    with source.open('rb') as f:
        if f.read(len(SOURCE_MAP)) != SOURCE_MAP:
            raise ValueError(f'{name}: invalid native source map header')
    size = source.stat().st_size - len(SOURCE_MAP)
    if size <= 0 or size % SOURCE_ROW_BYTES:
        raise ValueError(f'{name}: incomplete native source map')
    isa = emitted / f'{name}.isa'
    with isa.open() as f:
        if f.readline().rstrip() != 'requested=x86-64-v3':
            raise ValueError(f'{name}: missing portable x86 ISA receipt')
    obj = emitted / f'{name}.o'
    return {'entry_count': len(module['entries']),
            'object': digest(obj), 'entries': digest(listing), 'source_map': digest(source),
            'isa': digest(isa)}


async def emit_fresh(args, modules, emitted, descriptors):
    semaphore = asyncio.Semaphore(args.native_jobs)

    async def emit(module):
        async with semaphore:
            command = [args.native_compiler, 'emit', args.manifest, args.exefs,
                       module['name'], emitted, '--jobs', str(args.native_workers),
                       '--jobserver-fds', ','.join(map(str, descriptors))]
            if args.native_capture and args.native_capture[0] == module['name']:
                command[1] = 'emit-capture'
                command.extend(args.native_capture[1:])
            child = await asyncio.create_subprocess_exec(*command, pass_fds=descriptors)
            try:
                if code := await child.wait():
                    raise subprocess.CalledProcessError(code, command)
            except asyncio.CancelledError:
                if child.returncode is None:
                    try:
                        child.terminate()
                    except ProcessLookupError:
                        pass
                    await child.wait()
                raise
            return await asyncio.to_thread(emitted_identity, module, emitted)

    async with asyncio.TaskGroup() as group:
        tasks = {module['name']: group.create_task(emit(module))
                 for module in sorted(modules, key=lambda row: len(row['entries']))}
    return {name: task.result() for name, task in tasks.items()}


def retain(args, modules, emitted, admission):
    stored = args.reuse_native_emission
    prior = json.loads(stored.read_text())
    if (any(prior.get(key) != value for key, value in admission.items())
            or set(prior['modules']) != {module['name'] for module in modules}):
        raise ValueError('frozen Rust emission has a different source or module inventory')
    original = stored.parent / 'native'
    for module in modules:
        name = module['name']
        for ext in ('o', 'entries', 'native-pcmap', 'isa'):
            path = emitted / f'{name}.{ext}'
            path.hardlink_to(original / path.name)
        if emitted_identity(module, emitted) != prior['modules'][name]:
            raise ValueError(f'{name}: frozen Rust emission identity changed')
    return prior


def native_products(args, work, manifest_sha):
    modules = json.loads(args.manifest.read_text())['modules']
    names = [module['name'] for module in modules]
    if not names or len(names) != len(set(names)) or any(
        not re.fullmatch(r'[a-z][a-z0-9_]*', name) for name in names
    ):
        raise ValueError('invalid native module inventory')
    if args.native_capture and args.native_capture[0] not in names:
        raise ValueError('capture module is not in the execution manifest')
    capture = {'native_capture': args.native_capture} if args.native_capture else {}
    emitted = work / 'native'
    emitted.mkdir(mode=0o700)
    admission = {
        'schema': 1, 'manifest': manifest_sha, 'execution_revision': args.execution_revision,
        'source_identity': source_identity(), 'native_capture': args.native_capture,
    }
    if args.reuse_native_emission:
        receipt = retain(args, modules, emitted, admission)
    else:
        compiler = {'path': str(args.native_compiler), 'sha256': digest(args.native_compiler)}
        print(f'native worker budget={args.native_workers} module jobs={args.native_jobs}', flush=True)
        with worker_budget(args.native_workers) as descriptors:
            receipt = dict(admission, compiler=compiler,
                           modules=asyncio.run(emit_fresh(args, modules, emitted, descriptors)))
    write_json(work / 'native-emission.json', receipt)
    objects = {emitted / f'{name}.o': receipt['modules'][name]['object'] for name in names}
    return objects, {
        'compiler': receipt['compiler'],
        **capture,
        'isa': {name: {'path': f'native/{name}.isa', 'sha256': receipt['modules'][name]['isa']}
                for name in names},
        'source_maps': {
            module['name']: {
                'path': f'native/{module["name"]}.native-pcmap',
                'sha256': receipt['modules'][module['name']]['source_map'],
                'base': module['base'], 'size': module['size'],
            }
            for module in modules
        },
    }
