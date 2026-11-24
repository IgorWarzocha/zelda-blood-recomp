# Original Zstd call capture

The corrected observer captured paired memory for both original helpers on
the native Forest route and the host exited cleanly. No host decoder or
dispatch replacement is enabled. The conditional host-Zstd checkbox in
[fritchii-transfer-checklist.md](fritchii-transfer-checklist.md) remains open.

## Reached work and source identity

The retained original run
`build/diagnostics/20261124T041052.942048Z-performance` has 10,164 CPU sample
records over approximately 24.002 seconds. Joining its actual mapped native
library with its retained source map nominates 419 stacks in the original
main Zstd address range. The sequence core at `main+0xF02E0` occurs in 380
stacks, with 78 direct native leaf samples. The four-stream Huffman helper at
`main+0xF0860` has 32 direct leaf samples. The nominated stacks also contain
245 clock leaf samples and 42 native admission leaf samples. Inclusive counts
overlap and are neither call counts nor exclusive CPU time.

The retained native library SHA-256 is
`f7c573ad5cbc7b540bb4fb1af6b24ba84398af1a3768967488221470c6db3675`.
Its build ID is `6480b602dee2dc11ea85d59b1feaed84fc5a0e52`.
The main native source map SHA-256 is
`320abeebc929e80b3e9a47715babbf9ea91e8f9547045eba3ec406776691e99e`.
The execution-product receipt records execution revision
`017c4697604c7ec654ef1021958061627aa40427` and manifest SHA-256
`03ed7fc500cbc9fab1f2b838e95ef710a548e04bbf753bdd1bcb4fdcc08ae859`.
Raw CPU stacks, original executable bytes and disassemblies remain private.

The capture owner requires the complete prepared main NSO SHA-256
`ca344998b12a1b9c98444162dde46f9f6a53326e6107434bc42dfae2bc4a5eb4`
at base `0x7000000000`, and the complete SDK NSO SHA-256
`3256a316e02a1d7e9349172de7ece03b3771948e85f5a09a6f81651f73e9e9fc`
at base `0x7005200000`.
[Native loading](../host/src/native_load.rs) verifies every complete ExeFS
file against the native product before startup. The
[capture qualifier](../host/src/zstd_capture/qualification.rs) additionally
rejects generated image patches touching either selected helper or its
identified original code dependencies. The private provenance receipt retains
all admitted module/file identities and the entire image-patch inventory.

The original main build ID
`E0F3CCFAF50065AE4EA01EB5AEB13B1A45DA3348` and reference prologues corroborate
the locations. They do not qualify code on their own. A matching Zstd 1.4
family layout also does not establish an exact upstream patch version.

## Original boundary inventory

| Original entry | Contract established from the admitted instructions |
| --- | --- |
| `main+0xF02E0` | Sequence/bit-state loop, through `main+0xF0844`. One ordinary return at `main+0xF0840`. |
| `main+0xF0860` | Four-stream Huffman X1 decode, through `main+0xF1788`. Returns at `main+0xF0FC8`, `main+0xF0FD8` and `main+0xF1074`. No direct calls. |
| `main+0x348B4A0` | Sequence end-copy helper, through `main+0x348B608`. Called at `main+0xF0780`. |
| `main+0x3C423F0` | Original import stub. Relocation `main+0x4CBF3C0` names `memmove`. |
| `sdk+0x78F040` | Exported original `memmove`, 380 bytes. Overlap paths copy in the original direction. Its disjoint path tails through `sdk+0x857270`. |

The SDK disjoint-copy route uses the existing imported-copy boundary. Its
CPU visibility, fault handling and state updates remain the existing runtime
operation. See [copy_calls.rs](../host/src/copy_calls.rs).

### Sequence arguments and state

| Register | Original meaning |
| --- | --- |
| x0 | Original decompression context |
| x1 | Mutable sequence/bit state, 0x70 bytes |
| x2 | Pointer to the mutable remaining-sequence count, u32 |
| x3 | Pointer to the mutable current literal pointer, u64 |
| x4 | Current output pointer |
| x5 | Output end pointer |

Original callers occur at `main+0xEDC08`, `main+0xF4E30` and
`main+0xF678C`, inside the original multi-frame, continue and block paths.
The state and count/literal-pointer slots are caller-owned stack data.

The selected routine reads context fields at `+0x7050` (prefix start),
`+0x7058` (virtual start), `+0x7060` (dictionary end), and `+0x7138`
(literal size). It does not own the streaming context, dictionary allocation,
frame header, checksum, or entropy-table construction.

| State offset | Value |
| --- | --- |
| 0x00 | Bit container, u64 |
| 0x08 | Bits consumed, u32 |
| 0x10 / 0x18 | Current bitstream pointer / stream start |
| 0x28 / 0x30 | Literal-length FSE state / table pointer |
| 0x38 / 0x40 | Offset FSE state / table pointer |
| 0x48 / 0x50 | Match-length FSE state / table pointer |
| 0x58 / 0x60 / 0x68 | Three repeat offsets, u64 |

Each original FSE symbol occupies eight bytes. The table may belong to the
original context, dictionary, or immutable default data. The observer borrows
the original table mapping. It creates no host table/context twin.

The routine's fast copies are wider than the nominal literal or match.
Small-offset matches use ordered overlap-sensitive copies. External dictionary
copies can split into dictionary and prefix portions. Logical decompressed
output alone is therefore insufficient to validate a replacement.

On ordinary exit, including error return, the routine writes back bits consumed,
remaining count, current literal pointer, current bitstream pointer, bit
container, the three FSE states and repeat offsets. The original ordering is
observable when state slots alias. The original final NZCV comes from the
comparison of bits consumed with 64. The routine restores its saved x19 through
x28 and LR, restores SP, and reloads the low half of V8 through a D-register
load, which clears the upper half. All other caller-visible register effects
must come from the original capture or complete instruction reasoning.

The helper returns output progress or an original encoded error. The selected
loop has -70 and -20 routes. The end-copy dependency additionally has a -1 route.
The slow path validates output/literal bounds before copying, but can copy
literals and advance the literal pointer before rejecting a history offset.
It can also mutate its sequence triple on the original stack. An error
return is not a transaction rollback.

The sequence frame is 0x170 bytes. The end-copy helper adds a 0x40-byte frame.
The original SDK memmove uses no guest stack frame. The capture includes the
0x1B0-byte selected stack extent, including retained original LR stores.

### Huffman arguments and state

The Huffman helper receives destination in x0, output size in x1, compressed
source in x2, compressed size in x3 and the original decode table in x4.
It reads three stream lengths from the first six source bytes. Its X1 table
uses a four-byte header and two-byte symbol entries. The original producer
at `main+0xF2D30..0xF2D5C` clears the class byte at +1, writes the
table log at +2 and preserves the original byte at +3. The decoder loads a
halfword at +2 but derives the table index with a modulo-64 shift count.
The upper byte does not contribute. The observer reads the log byte and
retains the X1 class check and the 1 through 12 log bound. It does not alter
the header or the decoder.

Original callers occur at `main+0xEC9B0`, `main+0xF3F1C` and
`main+0xF68E0`. The original table builder also tails into the helper at
`main+0xF2DBC`. The original helper can return -20, -72 or -1, including
branches after it has established its stack frame. Its exact reads, writes
and return path still execute on any observation decline.
The selected helper does not allocate a decoder or update streaming history.
Its 0xB0-byte guest stack frame and all live registers are captured.

This observer has no authority to replace other Huffman table classes or to
manufacture a compressed input that reaches a desired error.

## Why the observer is non-reentrant

A `register_host` wrapper followed by nested `NativeGuest::enter` is not
transparent. [bridge_enter_begin](../compiled-guest/bridge/src/frame.rs)
temporarily installs RET_HOST in LR and clears the guest continuation chain.
The original sequence prologue then stores that different LR to guest stack.
Restoring registers at nested exit would not restore the original stack bytes.

The selected route instead keeps the current native execution Frame:

1. The optional observer selector makes
   [native leaf admission](../compiled-guest/bridge/src/checkpoint.rs) decline
   for a qualified observed entry. Both selective leaf calls and linked public
   calls take their existing full-publication fallback in
   [native calls](../lifter/src/native/calls.rs).
2. Ordinary dispatch resolves the original GuestFn. The
   [gateway](../compiled-guest/bridge/src/gateway.rs) selects the diagnostic
   assembly route only after original lookup and checkpoint handling.
3. The [assembly wrapper](../compiled-guest/bridge/src/observation.s) calls the
   pre-observer, calls that original GuestFn exactly once, and observes its
   ordinary return. It never assigns a new guest LR, SP, PC or continuation.
   No Rust frame spans original guest execution. Normal native RET flushes
   dirty fields and returns action zero without changing Cpu.pc to LR in
   [return lowering](../lifter/src/native/lower.rs). The capture retains that
   published-PC convention and records the original link register separately.
4. Each observer callback preserves the complete guest FP environment while
   using the current owner's host environment. It cannot schedule, enter guest
   execution, change GuestCore ownership or switch fibers.
5. A stop or nonlocal jump may abandon the assembly wrapper. A pending record
   then has no return observation. No return value or error mutation is invented.

The observation selector and assembly route are compiled only with bridge
feature `original-call-observer`. Normal bridge builds contain neither the
extra leaf/dispatch selection nor an observer export. The separate optional
startup capability changes neither Cpu, Call, image ABI 4 nor fiber Frame
layout. It respects the existing outermost-owner handoff by leaving that owner
and frame in place.

## Memory ownership and bounds

[CpuReadLoan](../memory/src/host/diagnostic_read.rs) is scoped to the original
AddressSpace and its GPU guard/history owner. Both locks are acquired with
try-lock semantics. A busy owner declines the capture. It requires readable
permissions, the original healthy mapping, and no intersecting GPU-owned
pages. Mutable ranges require their original shared canonical backing.
Shared bytes are read positionally through their retained original memfd using
FileExt, so concurrent native stores do not create a non-atomic Rust read/write
data race. No per-read descriptor clone is needed. Unshared ranges must be
read-only on every page before a raw copy is allowed.

The loan performs no GPU publication, page admission, native PTE preparation,
write-watch harvest, mapping change, or process_vm operation. It lends a
bounded copy of the original CPU-readable bytes and records reservation
identity, offset and topology. The capture retains only the existing Arc<()>
reservation token across the call, preventing allocator-address ABA without
pinning the mapping, backing, broker or AddressSpace. The serialized pointer
is a diagnostic label, not the proof. The exit capture must borrow that same
mapping and topology. No mapping or guard lock survives into guest execution.

This is an observation cut, not a freeze of concurrent native CPU writers.
Captured bytes alone do not prove exclusive input ownership or make an
otherwise unsupported replacement class safe.

The [capture plan](../host/src/zstd_capture/plan.rs) includes original state,
selected stack bytes, input, output padding, tables and bounded prefix/external
dictionary history. Overlapping selected virtual ranges are merged before
copying. Capture limits are 128 KiB of compressed/literal block data,
256 KiB per history span, 512 KiB of output capacity, and 2 MiB of merged
ranges per observation. Larger or malformed layouts decline before original
execution. At most eight full selected-memory records and one register-only
record are retained per helper, with one in-flight observed call globally.
Other original calls proceed without waiting. No decompression work is
serialized by the diagnostic claim.

An entry records all 32 integer slots, SP, PC, NZCV, FPCR/FPSR, SIMD registers,
TLS fields, exclusive state and continuation/runtime owner fields. The exit
captures the original returned state and the same selected memory ranges.
Naturally reached errors retain their original register result and observed
partial mutations. No error case is fabricated.

Owned payloads stay in memory until the original guest and workers have stopped
and joined in [enter.rs](../host/src/enter.rs). New private files are then
written outside the guest core and memory owners. The directory is mode 0700
and files are mode 0600. A fatal process exit may leave provenance without a
completed capture receipt. That is not an accepted capture.

## Original game receipts

The corrected host was built from `571d3067` over accepted `96af20ad` with
Rust and Cargo 1.100.0. It reused the strict diagnostic DSO below because
its bridge, image and lowering inputs were unchanged. The loaded host build
ID was `9b100434ca9a8963b7584fbae2f5bb399112c93c`. The same-process map
and file stamps tie the executable and DSO to
`20261124T121933.848791Z-performance`. This run used the native NVN route
and FSR Quality. At 101.924 seconds the retained game-window frame shows
Link and the Talk prompt in Kokiri Forest. The child and compositor both
exited zero without stop escalation.

| Original helper | Observer entry arrivals | Records | Ordinary returns | Paired selected-memory records |
| --- | ---: | ---: | ---: | ---: |
| Sequence | 34,134 | 9 | 9 | 7 |
| Huffman X1 | 23,896 | 8 | 8 | 8 |

All seventeen records preserved SP, LR, x19 through x29 and the original
thread and continuation owner. No callback panic or original error return
was observed. One sequence entry exceeded a range or size bound and kept
only registers. One sequence exit declined on AddressSpace contention.

Every captured Huffman table had class 0, a log from 9 through 11 and a
nonzero byte at +3. Applying the old halfword-based bound to those same
original bytes rejects all eight tables. The corrected observer captured
each table and the paired input and output spans. Compressed input and
table bytes were unchanged at the observation cuts, output bytes changed,
and x0 returned the original requested output size in all eight calls.
These observations do not freeze concurrent writers or qualify unobserved
error cases.

The first corrected attempt, `121425`, had already captured fifteen paired
records when AMDGPU reported compute and graphics ring timeouts during
Load. The host refused device completion and exited 1. An observer-unset
control, `121728`, and the accepted observer-on run above used the same
host, DSO, profile and original input route. Both exited cleanly. The reset
did not reproduce in either run and is not attributed to the observer.

### Earlier observer coverage

The strict diagnostic relink retained all 297,415 native entries at execution
revision `017c4697`. Its linked build ID is
`452303ea7230f27fb9bb0142b8a2bb2f3c6bc649`. No hot-RX companion or normal
guest replacement was installed. The first launch, `071950`, failed before
guest execution because the new directory's parent did not exist. After
creating just that parent, the same host and guest product ran in
`20261124T072052.411121Z-performance` on host source `28fc2861`.
Its same-process maps and unchanged file identities join the loaded host
and diagnostic DSO to the run. The retained `window-169.png` shows Link in
Kokiri Forest with the Talk prompt. The child and compositor both exited
zero without stop escalation.

| Original helper | Observer entry arrivals | Records | Ordinary returns | Paired selected-memory records |
| --- | ---: | ---: | ---: | ---: |
| Sequence | 35,039 | 9 | 9 | 7 |
| Huffman X1 | 24,462 | 1 | 1 | 0 |

All ten recorded ordinary returns preserved the captured SP, LR and guest
continuation owner. No observed record returned an error, and the observer
recorded zero callback panics. One sequence exit declined because the
original mapping or topology changed. A second sequence record was
register-only after entry contention. Huffman's record was register-only
after a layout decline. The old planner treated bytes +2 and +3 as a single
integer for table sizing. That rejects valid tables with a nonzero +3.
The private record does not retain that declined header, so it cannot
establish the fraction of declines from that particular predicate.

Entry arrivals count calls reaching the observer, including arrivals after
the attempt or record budget is exhausted. They are not an exhaustive count
of all original call routes, a per-frame rate or a count of decoder
replacements. The recorded PC is the original published PC, not the LR.
These runs exercised the observer, but its diagnostic routing and bounded
snapshots make them unsuitable for an FPS comparison.
The earlier `041052` sampling receipt is separate evidence: 110 direct
leaf records across the two helpers out of 10,164 process records in that
window. This is sampled CPU attribution, not elapsed frame time or a
speedup estimate.

## Integrator gate

Build and original game execution require the integrator's CPU grant.
No synthetic input is part of this workflow.

Build the frozen candidate with the runner's Rust/Cargo 1.100.0 validation.
Reuse the retained diagnostic DSO and matching execution-product receipt if
its bridge, image and lowering inputs still match the candidate. If those
inputs change, build the bridge with `--features original-call-observer` and
relink with `compiled-guest/tools/link_guest.py --original-call-observer`.
`--reuse-native-emission` retains original objects only after its source and
ABI checks pass. Keep the execution receipt and source maps with the DSO.

Set `CAPTURE_PARENT` to an unused absolute path under the private capture
root. `PROFILE`, `GAME_ROOT`, `DIAGNOSTIC_DSO` and `DIAGNOSTIC_PRODUCT`
are the retained, qualified paths. Use the production FSR preset and
the same four-press route as `072052`. From the frozen candidate checkout:

```sh
mkdir -m 700 "$CAPTURE_PARENT"
hc run --bg --name zelda-zstd-original -- env \
  ZELDA_ZSTD_CAPTURE="$CAPTURE_PARENT/original-calls" \
  ZELDA_GUEST_ORDINARY_RX=1 \
  python3 tools/run-game.py performance --build --cpu-limit 75 \
  --private-display --profile "$PROFILE" --game-root "$GAME_ROOT" \
  --native-code "$DIAGNOSTIC_DSO" --native-product "$DIAGNOSTIC_PRODUCT" \
  --preparation-seconds 120 --seconds 110 --input-delay 20 --input-pulses 4
```

Leave the final `original-calls` directory absent. An unqualified image,
missing bridge capability or existing destination fails at startup. An
unset variable installs nothing. Keep original bytes private.

After the actual run exits, use
`python3 tools/zstd_capture.py PRIVATE_CAPTURE_DIRECTORY`.
The reader validates the original image provenance and bounded binary format,
writes a new private analysis JSON, and prints counts without payload bytes.
It reports original register changes, published PC, original LR and SP relationships,
continuation-owner preservation and hashes/byte-change counts for selected
memory. Missing returns and declined reads remain explicit.

Require ordinary returns and paired selected-memory records for both
helpers on the corrected host, recognizable Forest, a clean exit, no callback
panic and original return and owner checks. Review incomplete and
register-only records separately. Naturally absent error cases remain
dynamically unqualified. If the corrected Huffman path still declines, use
its actual reason and original operand layout before changing any bound or
authority check.

## Scoped build acceptance

The [public build receipt](../build/zstd-observer-check-20261124T061807Z/public-receipt.json)
binds both scoped attempts to their clean source commits, exact commands,
Rust/Cargo 1.100.0 identities, private target directories and kernel limits.

| Source | Release host check | Observer bridge archive |
| --- | --- | --- |
| `3becb30fa180c41a8fa6a718e787722a81439c65` | Failed with three unsafe-code lint errors, 13.885 s | Passed, 2.310 s |
| `22fc7bc0e405b3de66fa127ff133f2b815144c0d` | Passed, 14.244 s | Passed, 2.325 s |

The narrow correction adds the same module-boundary unsafe allowance used by
the other host ABI modules. It also creates reader output with
`O_CREAT | O_EXCL` and explicit mode 0600, including a supplied `--out` path.
The initial failure is retained in the receipt.

Both attempts used 12 Cargo jobs under the shared 75% aggregate CPU ceiling,
a private 75% memory ceiling and zero swap. The corrected attempt's kernel
memory peak was 1,762,082,816 bytes, with no memory-high, maximum or OOM events.
Its owned slice retired at 06:18:24 UTC on 2026-11-24; the cgroup disappeared
and its unit was inactive/dead. The primary target and default `f7c573ad`
native library were not modified.

The built observer archive is 8,770,002 bytes with SHA-256
`e13e16b273af43258c4f0c07fc26fa17b1568367f0ba2ba7311d86704bd631f1`.
The scoped checks compiled the optional bridge assembly. The separate
original-game receipt above establishes the diagnostic relink and
first capture. Neither qualifies a host decoder. No test or synthetic
input was run.

## Host substitution remains a later decision

The reference stream-context replacement is not ported. Its separate decoder,
mirrored history, dictionary cache and partial guest-state synchronization do
not establish this runtime's original ABI or safe fallback.

A host kernel can be proposed only after the original captures and complete
source contract establish its exact supported class. It must preserve original
table/dictionary ownership, aliasing, overlapping copies, fault order, error
mutations and caller-visible registers/flags. Unsupported input must fall back
before any effect. It must not fall back after partially decoding or leave a
stale entropy/history twin in the guest.

The reference implementation and its outcome remain comparison material:
[Lichii host-Zstd commit](https://github.com/zortos293/Lichii/commit/4e3142e4f91264b06a06209a355c0ce5b9e41d05).
That result on another workload and machine does not measure this capture.
