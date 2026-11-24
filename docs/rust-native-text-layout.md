# Rust-native guest text layout

The production linker can order an existing Rust-native image from a bounded
original CPU capture. It reuses the emitted native objects and source maps.
Function ordering belongs to the final ELF link; it does not change native
lowering, cache identity, worker count or source-map offsets.

## Admission and ownership

The normal strict link uses the run nominated by
`build/compiled-guest/layout-profile`. It derives the exact sampled ELF
path from that run. Without an eligible nomination it links ordinary RX
and records why. Explicit `--layout-profile RUN --layout-profile-dso EXACT_SO`
requires paired qualification and stops on admission failure. The run must retain its original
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
profile. Diagnostic instruction captures and original-call observer products
cannot supply an ordinary layout profile or enable that layout mode. Strict
admission checks the sampled and linked ELFs for the original-call gateway
and installer, even if the receipt or command line omits the observer marker.
Bridge-only changes may retain native code ownership, but require their own
runtime acceptance.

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

The ordered image receives a `.so.hot-rx` companion when admission proves a
smaller sampled prefix of one to sixteen 2 MiB pages, below the complete RX
size. The unordered member never receives one. The companion binds the exact
ordered ELF hash, build ID and segment geometry.

The loader retains at most 32 MiB of private RX per image. Before staging, the loader checks fresh
host and cgroup headroom for the possibly cold file prefix, populated base
pages and their replacement. It checks again before collapse for the
replacement pages. These are conservative admission checks, not
reservations. Neither check counts on reclaiming the file cache.

The loader checks the retained file and live mapping before requesting
huge-page backing. It preserves the installed bytes and entry addresses.
Insufficient headroom, unsupported mapping conditions or unsuccessful
collapse leave ordinary RX. The run must report actual backing before a
huge-page claim is valid.

The host hashes a new pinned ELF before remapping it. An owner-only
profile can retain that successful verification by kernel boot ID,
device, inode, extent and nanosecond change times. A matching immutable
incarnation can skip the repeated full-file hash. The live mapping and
prefix-byte checks still run on every installation.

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
