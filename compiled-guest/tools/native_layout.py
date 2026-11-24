"""Profile ordering of strict native objects, without changing their emission."""
from pathlib import Path
import subprocess

from native_emission import digest, write_json
from text_layout import (ALIGN_LINK, NoLayoutBenefit, capture_profile, companion_path,
                         hot_rx_admission, order_file, read_json, verify_native_objects, verify_order)


def output_paths(out):
    return out.with_name(out.stem + '-unordered.so'), companion_path(out)


def validate_options(args, parser):
    if bool(args.layout_profile) != bool(args.layout_profile_dso):
        parser.error('layout requires both --layout-profile and --layout-profile-dso')
    if not args.layout_profile:
        return
    if (args.frozen_mixed_link or args.native_capture
            or getattr(args, 'original_call_observer', False)):
        parser.error('native layout requires ordinary strict Rust-native execution objects')
    if not clean_outputs(args.out.absolute(), args.layout_profile_dso):
        parser.error('layout requires new ordered, unordered and adjacent hot-RX output paths')


def clean_outputs(out, sample_dso):
    control, companion = output_paths(out)
    paths = (out, control, companion, companion_path(control))
    return (out.suffix == '.so'
            and sample_dso not in (out.resolve(), control.resolve())
            and not any(path.exists() or path.is_symlink() for path in paths))


class NativeLayout:
    """Keep the original profile and exact native code owners through both links."""

    def __init__(self, args, manifest_sha):
        run = read_json(args.layout_profile / 'run.json')
        owner = run['native_code']
        captured = owner.get('product', {})
        if (captured.get('backend') != 'rust-native' or captured.get('native_capture')
                or captured.get('original_call_observer')):
            raise ValueError('layout profile is not an ordinary Rust-native execution product')
        self.product_path = Path(captured['receipt']).resolve(strict=True)
        self.product = read_json(self.product_path)
        expected = dict(schema=1, backend='rust-native', manifest=manifest_sha,
                        expected=digest(args.expected), execution_revision=args.execution_revision)
        if any(self.product.get(key) != value for key, value in expected.items()):
            raise ValueError('layout profile has a different original execution identity')
        if self.product.get('native_capture') or self.product.get('original_call_observer'):
            raise ValueError('diagnostic native products cannot supply ordinary layout profiles')
        dso = (args.layout_profile_dso or Path(owner['path'])).resolve(strict=True)
        if not clean_outputs(args.out.absolute(), dso):
            raise ValueError('original DSO or an existing layout artifact occupies an output path')
        self.profile = capture_profile(args.layout_profile, dso, ordinary_native=True)
        image, _, receipt = self.profile
        linked = dict(sha256=receipt['dso_sha256'], build_id=image.build_id)
        if (self.product.get('linked') != linked
                or any(captured.get(key) != self.product.get(key)
                       for key in ('backend', 'manifest', 'execution_revision'))
                or captured.get('build_id') != image.build_id):
            raise ValueError('layout profile receipt does not bind the exact sampled DSO')
        self.product_sha = digest(self.product_path)
        self.explicit = args.layout_profile_dso is not None

    def qualify(self, objects, lowering):
        """A familiar symbol name alone cannot admit a different native body."""
        original = self.product
        source_maps = original.get('source_maps', {})
        if (source_maps != lowering.get('source_maps')
                or original.get('isa') != lowering.get('isa')
                or original.get('compiler', {}).get('sha256')
                   != lowering.get('compiler', {}).get('sha256')):
            raise ValueError('layout source maps, ISA or native compiler differ from the profile')
        names = {name + '.o' for name in source_maps}
        if not names or {path.name for path in objects} != names:
            raise ValueError('layout native module inventory differs from the profile')
        hashes = {}
        for path, sha in objects.items():
            owner = self.product_path.parent / 'native' / path.name
            if original.get('objects', {}).get(str(owner)) != sha:
                raise ValueError(f'{path.name}: layout requires the exact sampled native object')
            hashes[path.name] = sha
        verify_native_objects(objects)
        return dict(profile_product=dict(path=str(self.product_path), sha256=self.product_sha),
                    native_objects=hashes, source_maps=source_maps, isa=lowering['isa'],
                    exact_sampled_native_objects=True)

    def link(self, work, out, command, admission):
        write_json(work / 'native-layout-inputs.private.json', admission)
        control, companion = output_paths(out)
        unordered_temp, ordered_temp = work / control.name, work / out.name
        ordinary = [*command, *ALIGN_LINK, '-o', unordered_temp]
        write_json(work / 'unordered-link.private.json', [str(word) for word in ordinary])
        subprocess.run(ordinary, check=True)
        planned = order_file(work, self.profile, unordered_temp, ordinary_native=True)
        sizes = lambda image: {name: size for name, (_, size) in image.functions.items()}
        if sizes(self.profile[0]) != sizes(planned[2]):
            raise ValueError('layout changed the sampled native function inventory or extents')
        ordered = [*command, *ALIGN_LINK, '-Xlinker',
                   '--symbol-ordering-file=' + str(planned[0]), '-o', ordered_temp]
        write_json(work / 'ordered-link.private.json', [str(word) for word in ordered])
        subprocess.run(ordered, check=True)
        try:
            receipt = verify_order(work, planned, ordered_temp, unordered_temp, ordinary_native=True)
        except NoLayoutBenefit as error:
            if self.explicit:
                raise
            ordered_temp.unlink()
            reason = str(error)
            print(f'layout: ordinary RX ({reason})', flush=True)
            return [(unordered_temp, out, work / 'execution-product.json',
                     dict(sha256=digest(unordered_temp), build_id=planned[2].build_id),
                     dict(text_layout=dict(mode='ordinary', reason=reason)))], None
        inputs = work / 'native-layout-inputs.private.json'
        proof = work / 'guest-text-layout.private.json'
        facts = dict(inputs=dict(path=inputs.name, sha256=digest(inputs)),
                     proof=dict(path=proof.name, sha256=digest(proof)))
        products = []
        for member, temporary, output, name, other in (
                ('unordered', unordered_temp, control, 'execution-product-unordered.json', out),
                ('ordered', ordered_temp, out, 'execution-product.json', control)):
            linked = {key: receipt[member][key] for key in ('sha256', 'build_id')}
            products.append((temporary, output, work / name, linked,
                             dict(text_layout=dict(member=member, counterpart=str(other), **facts))))
        return products, (companion, hot_rx_admission(receipt))
