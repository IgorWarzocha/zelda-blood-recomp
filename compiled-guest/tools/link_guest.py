#!/usr/bin/env python3
"""Link an ABI4 guest DSO with Rust-owned image metadata and execution bridge."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess

from execution_objects import BRIDGE_OBJECTS

PUBLIC = (
    'cg_describe', 'cg_enter', 'cg_enter_fused', 'cg_enter_leased', 'cg_enter_recorded',
    'cg_fiber_new', 'cg_fiber_finalize', 'cg_fiber_unref', 'cg_fiber_claim',
    'cg_fiber_release', 'cg_fiber_status', 'cg_fiber_current', 'cg_patch_table',
    'cg_configure_patches',
)
NATIVE_LIBS = ('-lgcc_s', '-lutil', '-lrt', '-lpthread', '-lm', '-ldl', '-lc')
ROOT = Path(__file__).resolve().parents[1]
SOURCE_MAP = b'ZCLIFPC\x01'
SOURCE_ROW_BYTES = 24


def digest(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def write_json(path, data):
    with path.open('x') as f:
        json.dump(data, f, indent=2)
        f.write('\n')


def run(*args):
    subprocess.run(args, check=True)


def mixed_objects(path, manifest):
    """Migration control. Keep the original strong/weak selection and order."""
    modules = json.loads(manifest.read_text())['modules']
    replaced = BRIDGE_OBJECTS | {module['name'] + '_table.o' for module in modules}
    paths = [Path(json.loads(line)).resolve()
             for line in path.read_text().splitlines() if line.strip()]
    if not {'tables_c.o', *(module['name'] + '_table.o' for module in modules)} <= {
        obj.name for obj in paths
    }:
        raise ValueError('mixed link does not have the original module tables')
    paths = [obj for obj in paths if obj.name not in replaced]
    if not paths or len(paths) != len(set(paths)):
        raise ValueError('empty or duplicate mixed execution inventory')
    return paths


def native_products(args, work):
    """The Rust compiler, not an external object's filename, grants admission."""
    modules = json.loads(args.manifest.read_text())['modules']
    names = [module['name'] for module in modules]
    if not names or len(names) != len(set(names)) or any(
        not re.fullmatch(r'[a-z][a-z0-9_]*', name) for name in names
    ):
        raise ValueError('invalid native module inventory')
    emitted = work / 'native'
    emitted.mkdir(mode=0o700)
    compiler_sha = digest(args.native_compiler)

    def emit(module):
        name = module['name']
        run(args.native_compiler, 'emit', args.manifest, args.exefs, name, emitted)
        with (emitted / f'{name}.entries').open() as entries:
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
        return emitted / f'{name}.o', {
            'path': str(source.relative_to(work)), 'sha256': digest(source),
            'base': module['base'], 'size': module['size'],
        }

    with ThreadPoolExecutor(max_workers=min(len(modules), args.native_jobs)) as tasks:
        products = list(tasks.map(emit, modules))
    objects, maps = zip(*products, strict=True)
    return objects, {
        'compiler': {'path': str(args.native_compiler), 'sha256': compiler_sha},
        'source_maps': dict(zip(names, maps, strict=True)),
    }


def link(args):
    out = args.out.absolute()
    if out.suffix != '.so' or out.exists() or out.is_symlink():
        raise ValueError('use a new guest .so output')
    rust = subprocess.check_output([args.rustc, '--version'], text=True).split()
    if rust[:2] != ['rustc', '1.100.0']:
        raise ValueError(f'guest dispatch needs Rust 1.100.0, got {" ".join(rust)}')
    work = out.parent / (out.stem + '-objects')
    work.mkdir(mode=0o700, parents=True)
    manifest_sha = digest(args.manifest)
    data, dispatch = work / 'image.o', work / 'dispatch.o'
    run(args.image_tool, args.manifest, args.expected, args.exefs, str(args.tick_hz), data)
    run(args.rustc, '--edition=2024', '--crate-name=guest_image_dispatch', '--crate-type=lib',
        '--target=x86_64-unknown-linux-gnu', '--emit=obj', '-O', '-Cpanic=abort',
        '-Crelocation-model=pic', ROOT / 'image/dispatch.rs', '-o', dispatch)
    if args.native_compiler is not None:
        backend = 'rust-native'
        objects, lowering = native_products(args, work)
        # Compiled offsets in the source map are those of the emitted core.
        route_flags = ['-Wl,--no-relax', '-Wl,--icf=none']
    else:
        backend = 'mixed-control'
        objects = mixed_objects(args.frozen_mixed_link, args.manifest)
        lowering = {}
        route_flags = ['-Wl,--wrap=_setjmp', '-Wl,--wrap=longjmp']
    if digest(args.manifest) != manifest_sha:
        raise ValueError('execution manifest changed during guest build')
    response = work / 'link.rsp'
    response.write_text(''.join(json.dumps(str(obj), ensure_ascii=False) + '\n'
                                for obj in [*objects, data, dispatch, args.bridge.resolve()]))
    exports = work / 'exports.map'
    exports.write_text('{ global: ' + '; '.join(PUBLIC) + '; local: *; };\n')
    temporary = work / out.name
    run(args.clang, '-fuse-ld=lld', '-shared', '-Wl,-Bsymbolic', '-Wl,-z,defs',
        '-Wl,-z,noexecstack', '-Wl,-z,relro', '-Wl,-z,now', '-Wl,-z,text', '-Wl,--gc-sections',
        '-Wl,--build-id=sha1', '-Wl,--version-script=' + str(exports),
        *route_flags, '@' + str(response), *NATIVE_LIBS, '-o', temporary)
    notes = subprocess.check_output(['readelf', '-n', temporary], text=True)
    build_id = re.search(r'Build ID: ([a-f0-9]+)', notes)
    if not build_id:
        raise ValueError('linked guest library lacks a build ID')
    write_json(work / 'execution-product.json', {
        'schema': 1,
        'backend': backend,
        'execution_revision': args.execution_revision,
        'manifest': manifest_sha,
        'expected': digest(args.expected),
        'linked': {'sha256': digest(temporary), 'build_id': build_id[1]},
        'objects': {str(path): digest(path) for path in [*objects, data, dispatch, args.bridge]},
        **lowering,
    })
    out.hardlink_to(temporary)
    temporary.unlink()
    print(out, flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('manifest', 'expected', 'exefs', 'image-tool', 'rustc', 'bridge'):
        parser.add_argument('--' + name, type=lambda s: Path(s).resolve(), required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--clang', default='clang')
    parser.add_argument('--tick-hz', type=int, required=True)
    recipe = parser.add_mutually_exclusive_group(required=True)
    recipe.add_argument('--native-compiler', type=lambda s: Path(s).resolve(),
                        help='Rust native-guest compiler; requires all declared guest entries')
    recipe.add_argument('--frozen-mixed-link', type=Path,
                        help='migration control only: trusted original mixed link response')
    parser.add_argument('--native-jobs', type=int, default=3,
                        help='maximum concurrent original modules to lower (default: 3)')
    parser.add_argument('--execution-revision', required=True,
                        help='source revision of the guest compiler or frozen mixed objects')
    args = parser.parse_args()
    if not re.fullmatch(r'[0-9a-f]{40}', args.execution_revision):
        parser.error('provide the complete code object source revision')
    if args.native_jobs < 1:
        parser.error('--native-jobs must be positive')
    os.umask(0o077)
    link(args)


if __name__ == '__main__':
    main()
