# Rust-native guest text layout

The production linker can order an existing Rust-native image from a bounded
original CPU capture. It reuses the emitted native objects and source maps.
Function ordering belongs to the final ELF link; it does not change native
lowering, cache identity, worker count or source-map offsets.

This implements the final-link ownership pattern from Echora `bc4cf7e` and
the bounded huge-page opportunity in `de3bcb9`. Their measurements do not
qualify this game's current native image.

## Admission and ownership

Use `compiled-guest/tools/link_guest.py` with both `--layout-profile RUN`
and `--layout-profile-dso EXACT_SO`. The run must retain its original
`cpu-profile-private/perf.data`, synchronization receipt, exact executable
maps, run manifest and native execution product. Keep the unstripped original
ELF and its complete emitted object directory.

The reader checks the sampled ELF bytes and build ID against the run and perf
recording. Its loaded-note owner must describe that exact executable segment.
The map and synchronization receipts must identify the same process lifetime
and monotonic clock. Only bounded leaf samples on identified guest workers
contribute weights. Callchain appearances, other threads and unmatched bytes do
not become guest instructions.

The strict layout owner additionally requires the original native manifest,
expected-image identity and execution revision. Every native module object,
compiler identity, ISA receipt and source map must match the sampled product.
Each guest function must occupy its own executable input section. A matching
guest symbol name alone does not establish matching code.

The current native compiler already emits these function sections. Prefer
`--reuse-native-emission` from the sampled image and retain its original
`--execution-revision`. A changed compiler or guest image needs a new original
profile. Bridge-only changes may retain native code ownership, but require
their own runtime acceptance.

## Paired products

Add the two layout options to the normal strict link command documented in
[compiled-guest/README.md](../compiled-guest/README.md). Choose a fresh
`--out candidate.so`. Profile decoding, object checks and both links must
run within the existing aggregate CPU and memory envelope.

The command links these products from the same complete input inventory:

| Product | Execution receipt | Purpose |
| --- | --- | --- |
| `candidate.so` | `candidate-objects/execution-product.json` | Sample-weighted guest function order |
| `candidate-unordered.so` | `candidate-objects/execution-product-unordered.json` | Aligned control with the original section order |

Pass the matching receipt with the runner's `--native-product` option,
especially for the unordered member. Both receipts live beside the shared
source maps and identify their actual linked ELF. The linker refuses to replace
an existing output or either adjacent hot-RX companion.

Both links preserve the complete public entry inventory, native function
extents, symbol resolution and return ABI. Relaxation and identical-code
folding remain disabled, preserving offsets within each native core. The
linker checks that retained inputs did not change across the pair. The image
and bridge are also common to both members.

Both products have an isolated, non-writable, 2 MiB-aligned executable load.
The private layout receipt records exact ELF identities and RX geometry,
profile sample ownership, ordered function count and the sampled 90% prefix.
The command rejects a pair that changes guest symbol extents or fails to
reduce that prefix. These are structural qualifications; they do not establish
hardware-counter or gameplay improvements.

## Backing the admitted prefix

The ordered image receives a `.so.hot-rx` companion only when the existing
admission proves a smaller sampled prefix of one to eight 2 MiB pages, below
the complete RX size. The unordered member never receives one. The companion
binds the exact ordered ELF hash, build ID and segment geometry.

The existing loader checks the retained file and actual live mapping before
requesting huge-page backing. It preserves the installed bytes and entry
addresses. Unsupported ownership or backing conditions keep ordinary RX;
the run must report actual backing before a huge-page claim is valid.

Keep order and backing comparisons separate:

1. Compare the unordered and ordered products with ordinary RX for both.
2. Compare the same ordered ELF with `ZELDA_GUEST_ORDINARY_RX=1` on the
   ordinary leg and that override absent on the huge-page leg.
3. Use the established frontend-counter capture to verify backing at both
   ends of each hardware window. A symbolized perf launch selects ordinary RX
   and cannot prove the huge-page leg.

Run the same original scene and bracket each window with inspected captures.
Retain linked code identity, useful frame throughput and the relevant
instruction-cache or instruction-TLB counters. A smaller prefix, successful
link or backing request alone cannot close the hot-text checklist item.

## Current evidence boundary

The original current Rust-native image is SHA-256
`f7c573ad5cbc7b540bb4fb1af6b24ba84398af1a3768967488221470c6db3675`,
build ID `6480b602dee2dc11ea85d59b1feaed84fc5a0e52`, with all 297,415
declared public entries. The retained profile
`20261124T054737.222060Z-performance` identifies that exact image.
Its Forest scene bracket was inspected at windows 78 and 109. The capture
is pinned for this named layout consumer using the existing retention marker;
raw samples, maps, game images and binary products remain private.

At source implementation time, the original profile's weighted ownership
join, same-object link pair and current-image runtime qualification remain
pending. The earlier ordered-ELF pair
`20261123T151256.519349Z-performance` and
`20261123T151621.037874Z-performance` found 45.6% fewer L2 instruction-TLB
misses per million instructions with flat Forest FPS. That experiment changed
backing of an earlier ELF. It does not establish a current Rust-native layout
or gameplay gain.

The [Echora checklist](echora-transfer-checklist.md) stays open until the
current image satisfies its original-input and runtime gates. Further
scene coverage and layout refinement remain ongoing work after a qualified
implementation.
