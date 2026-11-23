#!/usr/bin/env python3
"""Link an ABI4 guest DSO with Rust-owned image metadata and execution bridge."""
import argparse
import hashlib
import json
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


def link(args, objects, backend):
    out = args.out.absolute()
    if out.suffix != '.so' or out.exists() or out.is_symlink():
        raise ValueError('use a new guest .so output')
    rust = subprocess.check_output([args.rustc, '--version'], text=True).split()
    if rust[:2] != ['rustc', '1.100.0']:
        raise ValueError(f'guest dispatch needs Rust 1.100.0, got {" ".join(rust)}')
    work = out.parent / (out.stem + '-objects')
    work.mkdir(mode=0o700, parents=True)
    data, dispatch = work / 'image.o', work / 'dispatch.o'
    run(args.image_tool, args.manifest, args.expected, args.exefs, str(args.tick_hz), data)
    run(args.rustc, '--edition=2024', '--crate-name=guest_image_dispatch', '--crate-type=lib',
        '--target=x86_64-unknown-linux-gnu', '--emit=obj', '-O', '-Cpanic=abort',
        '-Crelocation-model=pic', ROOT / 'image/dispatch.rs', '-o', dispatch)
    response = work / 'link.rsp'
    response.write_text(''.join(json.dumps(str(obj), ensure_ascii=False) + '\n'
                                for obj in [*objects, data, dispatch, args.bridge.resolve()]))
    exports = work / 'exports.map'
    exports.write_text('{ global: ' + '; '.join(PUBLIC) + '; local: *; };\n')
    wrappers = ['-Wl,--wrap=_setjmp', '-Wl,--wrap=longjmp'] if backend == 'mixed-control' else []
    temporary = work / out.name
    run(args.clang, '-fuse-ld=lld', '-shared', '-Wl,-Bsymbolic', '-Wl,-z,defs',
        '-Wl,-z,noexecstack', '-Wl,-z,relro', '-Wl,-z,now', '-Wl,--gc-sections',
        '-Wl,--build-id=sha1', '-Wl,--version-script=' + str(exports),
        *wrappers, '@' + str(response), *NATIVE_LIBS, '-o', temporary)
    notes = subprocess.check_output(['readelf', '-n', temporary], text=True)
    build_id = re.search(r'Build ID: ([a-f0-9]+)', notes)
    if not build_id:
        raise ValueError('linked guest library lacks a build ID')
    write_json(work / 'execution-product.json', {
        'backend': backend,
        'execution_revision': args.execution_revision,
        'manifest': digest(args.manifest),
        'expected': digest(args.expected),
        'linked': {'sha256': digest(temporary), 'build_id': build_id[1]},
        'objects': {str(path): digest(path) for path in [*objects, data, dispatch, args.bridge]},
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
    parser.add_argument('--frozen-mixed-link', type=Path, required=True,
                        help='migration control only: trusted original mixed link response')
    parser.add_argument('--execution-revision', required=True,
                        help='source revision that produced the frozen code objects')
    args = parser.parse_args()
    if not re.fullmatch(r'[0-9a-f]{40}', args.execution_revision):
        parser.error('provide the complete code object source revision')
    link(args, mixed_objects(args.frozen_mixed_link, args.manifest), 'mixed-control')


if __name__ == '__main__':
    main()
