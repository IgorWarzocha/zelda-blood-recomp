# Rust-native guest text layout

The production linker can order an existing Rust-native image from a bounded
original CPU capture. It reuses the emitted native objects and source maps.
Function ordering belongs to the final ELF link; it does not change native
lowering, cache identity, worker count or source-map offsets.

This implements the final-link ownership pattern from Echora `bc4cf7e` and
the bounded huge-page opportunity in `de3bcb9`. Their measurements do not
qualify this game's current native image.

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

The earlier eight-page limit bounded optional startup work and anonymous
retention. It was not a kernel limit. The current cap retains at most
32 MiB of private RX per image. Before staging, the loader checks fresh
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

## Current evidence boundary

The original current Rust-native image is SHA-256
`f7c573ad5cbc7b540bb4fb1af6b24ba84398af1a3768967488221470c6db3675`,
build ID `6480b602dee2dc11ea85d59b1feaed84fc5a0e52`, with all 297,415
declared public entries. The retained profile
`20261124T054737.222060Z-performance` identifies that exact image.
Its Forest scene bracket was inspected at windows 78 and 109. The capture
is pinned for this named layout consumer using the existing retention marker;
raw samples, maps, game images and binary products remain private.

The original-input qualification at source
`55de9bcf8e07227ebb481350d1cc0e63a05a8bc7` completed successfully. It
used the original normal bridge and reused every native emission object.
Both products preserved the original six-input hash inventory, all 297,415
entries, compiler, ISA and three source-map identities. The installed default
image remained unchanged.

The reader identified 83 guest-worker TIDs in the retained snapshot. Within the
bounded recording it found 991 direct DSO leaf samples; 723 belonged to 304
qualified guest functions and all 723 contributed to the order. The remaining
DSO leaves did not become guest-function weights. Both columns below evaluate
those same original sample weights and complete function extents.

| Structural measure | Unordered control | Ordered image |
| --- | ---: | ---: |
| Prefix containing complete functions for 90% of matched samples | 510 MiB / 255 pages | 24 MiB / 12 pages |
| 2 MiB bins intersecting sampled-function extents | 119 | 14 |
| Matched sample weight in complete functions below 128 MiB | 453 | 723 |

The ordered ELF is SHA-256
`8930b617a994d2982ab3dc731404d2289062ffdf1a04ed18fbdc8d1ef6b621e3`,
build ID `3f9a79735acd53406702f144f6f6ef2fdc6ac8ae`. Its control is
SHA-256 `38ac059b199afd7c819b51db3a6158d6a0593a6d1c1b90b99cfa029ac25982a5`,
build ID `b5860bb142504ddba1b27fe7dabad20078a69f2c`. The full private
qualification and layout receipts retain the commands and identities.
The stricter admission reproduced both ELFs byte for byte. The same
unordered link with the original-call observer bridge was rejected at
ELF inspection even without the observer export.

The original pair did not receive a companion because its twelve-page
prefix exceeded the former eight-page cap.

### Ordinary-RX Forest comparison

Desktop runs `20261124T102052.884872Z-performance` (unordered) and
`20261124T102307.849078Z-performance` (ordered) used the exact paired
ELFs, the retained host from the source profile, the same private profile
and warm caches, headless Gamescope, and FSR Quality. Both verified the
same native shader compiler and admitted the same 248 compute products
from cache without compiling them. The historical graphics recipe counts
differed slightly, but both prepared 913 driver products. Both guest
images had 4 KiB file RX at both PMU endpoints. Both runs reached the same
Kokiri Forest trail and exited cleanly.

| Measure | Unordered | Ordered |
| --- | ---: | ---: |
| Unprobed Forest FPS, from completed guest presents | 2.397 | 2.385 |
| Forest FPS during the matched part of the PMU windows | 2.303 | 2.200 |
| L2 instruction-TLB misses per million instructions | 379.2 | 379.9 |

The FPS intervals lie inside the inspected scene brackets and share the
same elapsed offsets from the third input release. The short, unprobed
comparison was effectively flat. The lower rate with counters attached
does not establish a normal-path regression. Whole-window PMU totals
include callback and host code on the 83 numeric guest workers, not only
compiled guest instructions. The ordered PMU window ended about 1.2 seconds
after the final inspected screenshot. The counters show no practical
improvement in this pair. Retain the ordering route and its exact proof,
without replacing the installed ELF on the strength of placement alone.

### Same-ELF backing comparison

Desktop runs `20261124T103330.286061Z-performance` (ordinary RX) and
`20261124T103713.455948Z-performance` (huge RX) both used the ordered
ELF above and the same fresh Rust 1.100.0 host. Only the ordinary leg set
`ZELDA_GUEST_ORDINARY_RX=1`. Both used the same warm profile, native
shader compiler, headless display and FSR Quality. They installed the
same 248 cached compute products and prepared 913 graphics driver
products each. Both reached the same
stationary Kokiri Forest scene, verified by stills outside the PMU
intervals, and exited cleanly.

| Measure | Ordinary RX | Huge RX |
| --- | ---: | ---: |
| Verified anonymous huge RX at each endpoint | 0 MiB | 24 MiB |
| Unprobed Forest FPS | 2.352 | 2.309 |
| Forest FPS during the matched part of the PMU windows | 2.230 | 2.230 |
| L2 instruction-TLB misses in the 20 s PMU window | 24.54 million | 23.08 million |
| L2 instruction-TLB misses per million instructions | 426.6 | 384.4 |
| Empty-decode-queue fetch stalls per million instructions | 3,932 | 3,330 |

Both matched PMU intervals contained 36 completed guest presents in
16.14 seconds. The short unprobed intervals contained 14 and 16 presents.
The full PMU counts cover the same 83 numeric guest workers in each
20-second window, including their host and callback code. L2
instruction-TLB misses fell 9.9% per instruction and 6.0% in total.
Normalized fetch stalls fell 15.3%. This isolates reduced frontend work
with huge backing, without establishing a frame-rate gain.

Both file RX mappings used ordinary pages, including the huge leg's
untouched suffix. The huge leg had 19.41 GiB of available headroom before
staging and 19.39 GiB before collapse. The run slice charged 10.67 and
11.15 GiB at the two PMU endpoints against its 21.10 GiB high limit.
Neither leg swapped or recorded a memory-limit event. Those slice totals
include more than guest RX. Retained anonymous backing is established by
the exact 24 MiB VMA, not by subtracting the slice totals.

First guest present took 19.7 seconds on ordinary RX and 22.9 seconds on
huge RX from game launch. That difference includes the startup path that
qualifies and stages the prefix. The capture did not time its individual
steps. Keep the verified backing route for eligible images. The paired
result does not qualify physical scanout or whole-game acceptance.

### Default selection and startup cost

The normal linker reproduced the ordered ELF and companion byte for byte
from the nominated capture. A nomination from a real run without a bounded
profile produced the byte-identical ordinary baseline and a named fallback
in the execution receipt. The verified candidate was selected through the
worktree's default guest symlink without replacing the installed baseline.

The default-route launches `20261124T104933.730353Z-performance` and
`20261124T105230.606202Z-performance` both reached the same Forest trail
and ended cleanly with 24 MiB of huge RX at both PMU endpoints. The loader
timed the uncached 690,296,072-byte ELF verification at 3.969 seconds.
Staging and moving the backed prefix took 9.3 ms. With the same host,
ELF and profile on the next launch, the retained inode proof avoided
hashing those bytes. Verification took 44 µs and staging 8.8 ms. First
guest present from launch was 24.1 seconds cold and 19.3 seconds with
the retained proof. These startup observations do not isolate
run-to-run differences outside the measured loader stages.

The earlier ordered-ELF pair
`20261123T151256.519349Z-performance` and
`20261123T151621.037874Z-performance` found 45.6% fewer L2 instruction-TLB
misses per million instructions with flat Forest FPS. That experiment changed
backing of an earlier ELF. It does not establish a current Rust-native layout
or gameplay gain.

The [Echora checklist](echora-transfer-checklist.md) stays open for wider
scene coverage, better placement and the one-time startup cost.
