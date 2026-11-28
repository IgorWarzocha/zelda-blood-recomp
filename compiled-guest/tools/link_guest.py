#!/usr/bin/env python3
"""Link an ABI4 guest DSO with Rust-owned image metadata and execution bridge."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess

from native_emission import digest, native_products, write_json
from native_workers import available_workers

PUBLIC = (
    'cg_describe', 'cg_enter', 'cg_enter_fused', 'cg_enter_leased', 'cg_enter_resolved',
    'cg_fiber_new', 'cg_fiber_finalize', 'cg_fiber_unref', 'cg_fiber_claim',
    'cg_fiber_release', 'cg_fiber_status', 'cg_fiber_current', 'cg_patch_table',
    'cg_configure_patches',
)
NATIVE_LIBS = ('-lgcc_s', '-lutil', '-lrt', '-lpthread', '-lm', '-ldl', '-lc')
ROOT = Path(__file__).resolve().parents[1]
LAYOUT_PROFILE = ROOT.parent / 'build/compiled-guest/layout-profile'


def run(*args):
    subprocess.run(args, check=True)


def select_layout(args, manifest, objects, lowering):
    explicit = args.layout_profile is not None
    if getattr(args, 'original_call_observer', False):
        return None, {'mode': 'ordinary', 'reason': 'diagnostic execution product'}
    if not explicit:
        if not LAYOUT_PROFILE.exists() and not LAYOUT_PROFILE.is_symlink():
            return None, {'mode': 'ordinary', 'reason': 'no nominated original profile'}
        args = argparse.Namespace(**(vars(args) | {'layout_profile': LAYOUT_PROFILE}))
    try:
        from native_layout import NativeLayout
        layout = NativeLayout(args, manifest)
        admission = layout.qualify(objects, lowering)
    except (ImportError, KeyError, OSError, TypeError, ValueError,
            subprocess.CalledProcessError) as error:
        if explicit:
            raise
        return None, {'mode': 'ordinary', 'reason': str(error)}
    return layout, admission


def link(args):
    out = args.out.absolute()
    if out.suffix != '.so' or any(
        path.exists() or path.is_symlink() for path in (out, out.with_suffix('.so.hot-rx'))
    ):
        raise ValueError('use a new guest .so output with no adjacent hot-RX companion')
    rust = subprocess.check_output([args.rustc, '--version'], text=True).split()
    if rust[:2] != ['rustc', '1.100.0']:
        raise ValueError(f'guest dispatch needs Rust 1.100.0, got {" ".join(rust)}')
    work = out.parent / (out.stem + '-objects')
    work.mkdir(mode=0o700, parents=True)
    manifest_sha = digest(args.manifest)
    data, dispatch = work / 'image.o', work / 'dispatch.o'
    run(args.image_tool, args.manifest, args.expected, str(args.tick_hz), data)
    run(args.rustc, '--edition=2024', '--crate-name=guest_image_dispatch', '--crate-type=lib',
        '--target=x86_64-unknown-linux-gnu', '--emit=obj', '-O', '-Cpanic=abort',
        '-Crelocation-model=pic', ROOT / 'image/dispatch.rs', '-o', dispatch)
    objects, lowering = native_products(args, work, manifest_sha)
    # Compiled offsets in the source map are those of the emitted core.
    route_flags = ['-Wl,--no-relax', '-Wl,--icf=none']
    if digest(args.manifest) != manifest_sha:
        raise ValueError('execution manifest changed during guest build')
    response = work / 'link.rsp'
    response.write_text(''.join(json.dumps(str(obj), ensure_ascii=False) + '\n'
                                for obj in [*objects, data, dispatch, args.bridge.resolve()]))
    exports = work / 'exports.map'
    public = PUBLIC + (('cg_install_observer',) if args.original_call_observer else ())
    exports.write_text('{ global: ' + '; '.join(public) + '; local: *; };\n')
    command = [args.clang, '-fuse-ld=lld', '-shared', '-Wl,-Bsymbolic', '-Wl,-z,defs',
               '-Wl,-z,noexecstack', '-Wl,-z,relro', '-Wl,-z,now', '-Wl,-z,text',
               '-Wl,--gc-sections', '-Wl,--build-id=sha1',
               '-Wl,--version-script=' + str(exports), *route_flags,
               '@' + str(response), *NATIVE_LIBS]
    inputs = objects | {path: digest(path) for path in (data, dispatch, args.bridge)}
    sidecar = None
    layout, admission = select_layout(args, manifest_sha, objects, lowering)
    if layout:
        products, sidecar = layout.link(work, out, command, admission)
        if any(digest(path) != sha for path, sha in inputs.items()):
            raise ValueError('a retained link input changed between the layout pair')
    else:
        print(f"layout: ordinary RX ({admission['reason']})", flush=True)
        temporary = work / out.name
        run(*command, '-o', temporary)
        notes = subprocess.check_output(['readelf', '-n', temporary], text=True)
        build_id = re.search(r'Build ID: ([a-f0-9]+)', notes)
        if not build_id:
            raise ValueError('linked guest library lacks a build ID')
        products = [(temporary, out, work / 'execution-product.json',
                     dict(sha256=digest(temporary), build_id=build_id[1]),
                     {'text_layout': admission})]
    common = {
        'schema': 1,
        'backend': 'rust-native',
        **({'original_call_observer': 1}
           if getattr(args, 'original_call_observer', False) else {}),
        'execution_revision': args.execution_revision,
        'manifest': manifest_sha,
        'expected': digest(args.expected),
        'objects': {str(path): sha for path, sha in inputs.items()},
        **lowering,
    }
    for temporary, output, receipt, linked, facts in products:
        write_json(receipt, dict(common, linked=linked, **facts))
    if sidecar and sidecar[1]:
        from text_layout import private_write
        private_write(*sidecar)
        print(f'hot RX companion: {sidecar[0]}', flush=True)
    elif sidecar:
        print('layout: ordered product retained on ordinary RX (no bounded hot prefix)', flush=True)
    for temporary, output, receipt, _, _ in products:
        output.hardlink_to(temporary)
        temporary.unlink()
        print(output, flush=True)
        print(f'execution product: {receipt}', flush=True)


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
    recipe.add_argument('--reuse-native-emission', type=lambda s: Path(s).resolve(),
                        help='native-emission.json from matching sources on the same filesystem')
    parser.add_argument('--original-call-observer', action='store_true',
                        help='diagnostic only: export the matching observer-enabled bridge')
    parser.add_argument('--layout-profile', type=lambda s: Path(s).resolve(),
                        help='original bounded Rust-native run for same-object profile ordering')
    parser.add_argument('--layout-profile-dso', type=lambda s: Path(s).resolve(),
                        help='exact unstripped Rust-native DSO loaded in --layout-profile')
    parser.add_argument('--native-jobs', type=int, default=3,
                        help='maximum concurrent original modules to lower (default: 3)')
    parser.add_argument('--native-workers', type=int, default=available_workers(),
                        help='total native CPU workers across all modules (default: affinity/cgroup budget)')
    parser.add_argument('--execution-revision', required=True,
                        help='source revision of the guest compiler')
    args = parser.parse_args()
    if not re.fullmatch(r'[0-9a-f]{40}', args.execution_revision):
        parser.error('provide the complete code object source revision')
    if args.native_jobs < 1 or args.native_workers < 1:
        parser.error('--native-jobs and --native-workers must be positive')
    if args.layout_profile or args.layout_profile_dso:
        from native_layout import validate_options
        validate_options(args, parser)
    os.umask(0o077)
    link(args)


if __name__ == '__main__':
    main()
