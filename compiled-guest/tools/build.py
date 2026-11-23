#!/usr/bin/env python3
"""Build generated guest code plus the continuation island; never link a C runtime."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
from native_regions import build_native
from execution_objects import reuse
from distributed_clang import compile_jobs, enter_budget

GENERATED_MARKER = 'TOTK_RECOMP_' + 'GENERATED_FROM_GAME_CODE'


def run(args):
    subprocess.run([str(arg) for arg in args], check=True)


def glue(layout, manifests, hashes, tick_hz):
    lines = ['#include "bridge.h"', '#include "patches.h"',
             '#ifndef RT_IMAGE_PATCH_COUNT', '#define RT_IMAGE_PATCH_COUNT 0', '#endif',
             'static const CgImagePatch image_patches[] = {',
             '#if RT_IMAGE_PATCH_COUNT', '#define X(a, o, r) {a, o, r},',
             'RT_IMAGE_PATCHES(X)', '#undef X', '#else', '{0, 0, 0}', '#endif', '};',
             '_Static_assert(RT_IMAGE_PATCH_COUNT == 0 ||',
             'sizeof(image_patches)/sizeof(*image_patches) == RT_IMAGE_PATCH_COUNT,',
             '"image patch count");']
    for module in layout:
        name = module['name']
        lines += [f'extern const uint64_t {name}_fn_addrs[], {name}_fn_count;',
                  f'extern const GuestFn {name}_fn_ptrs[];']
    lines += ['static const CgModule modules[] = {']
    for module, manifest in zip(layout, manifests):
        lines.append('{%s, %sull, %sull, %d},' % (
            json.dumps(module['name']), module['base'], module['size'],
            manifest['function_count']))
    lines += ['};', 'static const CgHash hashes[] = {']
    for name, sha in sorted(hashes.items()):
        lines.append('{%s, %s},' % (json.dumps(name), json.dumps(sha)))
    lines += ['};', 'static const CgDescriptor descriptor = {',
              '4, sizeof(Cpu), _Alignof(Cpu), sizeof(modules)/sizeof(*modules),',
              'modules, sizeof(hashes)/sizeof(*hashes), hashes,',
              f'RT_IMAGE_PATCH_COUNT, image_patches, {tick_hz}ull}};',
              'const CgDescriptor *cg_describe(void) {']
    for module, manifest in zip(layout, manifests):
        name = module['name']
        lines += [f'if ({name}_fn_count != {manifest["function_count"]}) return NULL;',
                  f'for (uint64_t i = 0; i < {name}_fn_count; ++i) {{',
                  f'uint64_t pc = {name}_fn_addrs[i];',
                  f'if (!{name}_fn_ptrs[i] || pc < {module["base"]}ull ||',
                  f'pc >= {module["base"]}ull + {module["size"]}ull ||',
                  f'(i && pc <= {name}_fn_addrs[i-1])) return NULL;', '}']
    lines += ['return &descriptor;', '}', 'GuestFn cg_lookup(uint64_t pc) {',
              'const uint64_t *addresses = NULL; const GuestFn *functions = NULL;',
              'uint64_t count = 0;']
    for module in layout:
        name = module['name']
        lines += [f'if (pc >= {module["base"]}ull &&',
                  f'pc < {module["base"]}ull + {module["size"]}ull) {{',
                  f'addresses = {name}_fn_addrs; functions = {name}_fn_ptrs;',
                  f'count = {name}_fn_count;', '}']
    lines += ['uint64_t lo = 0, hi = count;', 'while (lo < hi) {',
              'uint64_t mid = lo + (hi-lo)/2;',
              'if (addresses[mid] < pc) lo = mid+1; else hi = mid;', '}',
              'return lo < count && addresses[lo] == pc ? functions[lo] : NULL;', '}']
    return '\n'.join(lines) + '\n'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('generated', 'exefs', 'expected', 'out'):
        parser.add_argument('--' + name, type=Path, required=True)
    parser.add_argument('--objects', type=Path,
                        help='trusted matching generated-only object tree (module/*.o)')
    parser.add_argument('--reuse-execution-objects', type=Path,
                        help='trusted matching prior mixed-library object directory; rebuild bridge only')
    parser.add_argument('--execution-revision',
                        help='source commit that produced the trusted execution objects')
    parser.add_argument('--clang', default='clang')
    parser.add_argument('--native-compiler', type=Path,
                        help='experimental Rust native-object compiler; no C intermediate for selected entries')
    parser.add_argument('--native-functions', type=int, default=4096,
                        help='native compilation budget per module (default: 4096; layout uses its retained inventory)')
    parser.add_argument('--native-retain-entries', type=Path,
                        help='prior native-*.entries inventory to retain within the native budget')
    parser.add_argument('--native-profile', type=Path,
                        help='rank extra native candidates by f_<hex-pc> SAMPLE_COUNT lines')
    parser.add_argument('--native-profile-extra', type=int, default=0,
                        help='extra native slots per module reserved for profiled entries')
    parser.add_argument('--fp-lane-div-census', action='store_true',
                        help='diagnostic guest build counting successful FDIV .2S as well as FP vector retries')
    parser.add_argument('--layout-profile', type=Path,
                        help='private bounded run directory for a profile-ordered guest library')
    parser.add_argument('--layout-profile-dso', type=Path,
                        help='exact unstripped guest DSO that was loaded in --layout-profile')
    parser.add_argument('--jobs', type=int,
                        help='desktop Clang workers (default and ceiling: 75%% of available CPUs)')
    parser.add_argument('--compile-server', default='server',
                        help='SSH alias for matching Clang workers (default: server)')
    parser.add_argument('--server-jobs', type=int,
                        help='server Clang workers (default and ceiling: 75%% of its available CPUs)')
    parser.add_argument('--server-clang', default='clang',
                        help='server Clang executable; its compiler bytes/version/target must match')
    parser.add_argument('--desktop-only', action='store_true',
                        help='explicit single-machine compilation; no silent server fallback')
    parser.add_argument('--tick-hz', type=int, required=True,
                        help='guest counter frequency, pinned into the library metadata')
    args = parser.parse_args()
    if args.reuse_execution_objects and (args.native_compiler or args.objects):
        parser.error('execution reuse cannot be combined with --objects or --native-compiler')
    if args.fp_lane_div_census and (args.objects or args.reuse_execution_objects):
        parser.error('--fp-lane-div-census needs fresh generated execution objects')
    if args.reuse_execution_objects and (args.reuse_execution_objects / 'fp-lane-div-census.h').exists():
        parser.error('FP lane census objects are only for their original diagnostic artifact')
    if args.native_retain_entries and not args.native_compiler:
        parser.error('native entry retention requires --native-compiler')
    if bool(args.layout_profile) != bool(args.layout_profile_dso):
        parser.error('layout requires both --layout-profile and --layout-profile-dso')
    text_profile = None
    if args.layout_profile:
        if (not args.native_compiler or not args.native_retain_entries or args.native_profile
                or args.objects or args.reuse_execution_objects):
            parser.error('layout requires fresh sectioned objects and exact --native-retain-entries')
        out = args.out.resolve()
        control = out.with_name(out.stem + '-unordered.so')
        companion = out.with_suffix('.so.hot-rx')
        if (out.suffix != '.so' or args.out.is_symlink() or out == args.layout_profile_dso.resolve()
                or any(path.exists() or path.is_symlink() for path in (out, control, companion))):
            parser.error('layout requires new ordered, unordered and adjacent hot-RX output paths')
    if (args.native_profile_extra < 0 or bool(args.native_profile) != (args.native_profile_extra > 0)
            or (args.native_profile and not args.native_compiler)):
        parser.error('profile selection requires --native-compiler, --native-profile and positive --native-profile-extra')
    if args.jobs is not None and args.jobs < 1:
        parser.error('--jobs must be positive')
    if args.server_jobs is not None and args.server_jobs < 1:
        parser.error('--server-jobs must be positive')
    if args.native_functions < 1:
        parser.error('--native-functions must be positive')
    if not 1 <= args.tick_hz <= 0xffffffff:
        raise ValueError('guest counter frequency must fit a nonzero uint32')
    status = enter_budget()
    if status is not None:
        return status
    if args.layout_profile:
        from text_layout import (ALIGN_LINK, capture_profile, hot_rx_admission, order_file,
                                 private_write, verify_native_objects, verify_order)
        text_profile = capture_profile(args.layout_profile, args.layout_profile_dso)
    root = Path(__file__).resolve().parents[1]
    generated = args.generated.resolve()
    layout = json.loads((generated / 'layout.json').read_text())
    hashes = json.loads(args.expected.read_text())['exefs_sha256']
    if not layout or not hashes:
        raise ValueError('empty layout or expected hashes')
    for name, sha in hashes.items():
        if Path(name).name != name or not re.fullmatch('[a-f0-9]{64}', sha):
            raise ValueError('invalid ExeFS hash entry')
        if hashlib.sha256((args.exefs / name).read_bytes()).hexdigest() != sha:
            raise ValueError(f'ExeFS hash mismatch: {name}')
    out = args.out.resolve()
    out.parent.mkdir(parents=True, exist_ok=True)
    work = out.parent / (out.stem + '-objects')
    work.mkdir(exist_ok=text_profile is None)
    objects, manifests, compilations = [], [], []
    flags = ['-O1', '-fPIC', '-fno-strict-aliasing', '-march=x86-64-v3',
             '-fvisibility=hidden', '-Wno-unused-label', '-Wno-return-type',
             '-I', root / 'native/include', '-I', generated, '-I', root / 'native']
    census = work / 'fp-lane-div-census.h'
    if args.fp_lane_div_census:
        census.write_text('#define CG_FP_LANE_FDIV_CENSUS 1\n')
        flags += ['-include', census]
    elif census.exists():
        parser.error('provide a separate --out for a non-census guest build')
    for module in layout:
        name = module['name']
        if not re.fullmatch('[a-z][a-z0-9_]*', name) or name not in hashes:
            raise ValueError('invalid or unhashed module name')
        manifest = json.loads((generated / name / 'manifest.json').read_text())
        if int(manifest['base'], 0) != int(module['base'], 0):
            raise ValueError(f'layout/manifest base mismatch: {name}')
        manifests.append(manifest)
    table_source = '// ' + GENERATED_MARKER + '\n' + glue(layout, manifests, hashes, args.tick_hz)
    patch_hash = hashlib.sha256((generated / 'patches.h').read_bytes()).hexdigest()
    table_source = '// Generated patch header SHA256: ' + patch_hash + '\n' + table_source
    native = None
    if args.native_compiler:
        native = build_native(args.native_compiler.resolve(), generated, args.exefs.resolve(),
                              layout, work, args.native_functions,
                              args.native_retain_entries, args.native_profile,
                              args.native_profile_extra,
                              function_sections=text_profile is not None)
        if text_profile:
            verify_native_objects(native.objects)
    if args.reuse_execution_objects:
        objects = reuse(args.reuse_execution_objects.resolve(), args.execution_revision,
                        root, table_source, work)
    for module, manifest in ([] if args.reuse_execution_objects else zip(layout, manifests)):
        name = module['name']
        for source in [*manifest['chunks'], name + '_table.c']:
            if Path(source).name != source or not source.endswith('.c'):
                raise ValueError('invalid generated source name')
            if args.objects:
                obj = args.objects.resolve() / name / Path(source).with_suffix('.o')
                if not obj.is_file():
                    raise ValueError(f'missing generated object: {obj}')
            source_path = generated / name / source
            routed = native and source_path in native.definitions
            if not args.objects or routed:
                obj = work / Path(source).with_suffix('.o')
                routing = ['-include', native.header] if routed else []
                if routed or text_profile:
                    routing.append('-ffunction-sections')
                if native and source_path in native.profile_definitions:
                    routing += ['-include', native.profile_header]
                compilations.append([args.clang, *flags, *routing, '-c', source_path, '-o', obj])
            objects.append(obj)
    compile_jobs(compilations, args.jobs or max(1, len(os.sched_getaffinity(0)) * 3 // 4),
                 None if args.desktop_only else args.compile_server,
                 args.server_jobs, args.server_clang, work)
    generated_glue = work / 'tables.c'
    generated_glue.write_text(table_source)
    bridge_sources = ['island.c', 'execution.c', 'services.c', 'fiber.c', 'fiber.S',
                      'jump.S', 'native_entry.S']
    if args.fp_lane_div_census:
        bridge_sources.append('fp_lane_probe.c')
    for source in [*(root / 'native' / name for name in bridge_sources), generated_glue]:
        obj = work / (source.name.replace('.', '_') + '.o')
        run([args.clang, *flags, '-Wall', '-Wextra', '-Werror', '-c', source, '-o', obj])
        objects.append(obj)
    exports = work / 'exports.map'
    exports.write_text('{ global: cg_enter; cg_enter_fused; cg_enter_leased; cg_enter_recorded; cg_describe; cg_fiber_new; cg_fiber_finalize; '
                       'cg_patch_table; cg_configure_patches; '
                       'cg_fiber_unref; cg_fiber_claim; cg_fiber_release; '
                       'cg_fiber_status; cg_fiber_current; local: *; };\n')
    response = work / 'link.rsp'
    if native:
        objects.extend(native.objects)
    response.write_text('\n'.join(json.dumps(str(obj)) for obj in objects) + '\n')
    if native:
        print('backend=mixed native-cranelift strong entries + baseline-c unsupported/unselected entries; no selected same-object baseline escape', flush=True)
    elif not args.reuse_execution_objects:
        print('backend=baseline-c', flush=True)
    # Reject unresolved helper symbols. No C runtime/host objects are inputs.
    temporary = out.with_suffix(out.suffix + '.tmp')
    linker = [args.clang, '-fuse-ld=lld', '-shared', '-Wl,-Bsymbolic', '-Wl,-z,defs',
              '-Wl,--wrap=_setjmp', '-Wl,--wrap=longjmp', '-Wl,-z,noexecstack',
              '-Wl,--gc-sections', '-Wl,--version-script=' + str(exports),
              '@' + str(response), '-lm']
    if text_profile:
        control_temp = control.with_suffix('.so.tmp')
        run([*linker, *ALIGN_LINK, '-o', control_temp])
        planned = order_file(work, text_profile, control_temp)
        run([*linker, *ALIGN_LINK, '-Xlinker', '--symbol-ordering-file=' + str(planned[0]),
             '-o', temporary])
        receipt = verify_order(work, planned, temporary, control_temp)
        admission = hot_rx_admission(receipt)
        if admission:
            private_write(companion, admission)
            print(companion)
        else:
            print('layout: ordered product retained on ordinary RX (no bounded hot prefix)')
        # Fail rather than replacing a product that arrived during this build.
        os.link(control_temp, control)
        control_temp.unlink()
        os.link(temporary, out)
        temporary.unlink()
        print(control)
    else:
        run([*linker, '-o', temporary])
        temporary.replace(out)
    print(out)


if __name__ == '__main__':
    raise SystemExit(main())
