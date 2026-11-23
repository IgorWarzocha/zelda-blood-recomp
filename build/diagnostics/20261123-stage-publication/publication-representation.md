# Publication representation from ordinary CPU evidence

The matched ordinary captures locate the recording-worker increase inside shader-input publication. This change removes temporary sparse serialization for dense records and per-edge tree allocation in resident directory construction. It also reuses sparse staging capacity beneath the existing physical slot owner.

## Evidence and scope

The current run is `20261123T045140.793760Z-performance`, recorded at `71e1bcd7` with runtime `61bd1e73`. The baseline is `20261123T050042.566941Z-performance`, recorded at `6ad1bc064d5783a522c8fa7fd7131944c8ca9771` with runtime `c6f2e7ae` and only the two profiler-tool commits. Both use the same 20-second, 199 Hz user-plus-kernel CPU capture after the ordinary FPS window. No causal capture is active. The paired FPS and clock qualifications are in `paired-no-causal-normal.md`.

The original system decoder lost almost all Rust callchains. The offline CPU owner decoded the same raw samples with official perf 7.2.11's supported libunwind backend against each run's retained executable. All 1,061 current recording-worker samples and all 751 baseline worker samples have at least two recovered frames. This is an offline decoder correction, not another workload run.

| Inclusive worker scope | Baseline samples | Current samples |
| --- | ---: | ---: |
| Old `PacketInputs::materialize` or current `Publication::packet` | 504 | 824 |
| `Source::seal` | 120 | 113 |
| All twelve recording workers | 751 | 1,061 |

The 320-sample increase under publication is of the same scale as the 310-sample worker increase. These are sampled CPU counts, not inclusive wall time or an estimate of recoverable FPS.

The current retained ELF was also used to resolve all 152 distinct `Publication::packet` caller PCs. Return addresses are resolved at the preceding byte with the executable PT_LOAD bias, including the 0x1000 difference between executable file offsets and ELF virtual addresses. The private source export contains all 824 publication samples. It is not checked in because it contains process addresses.

| Disjoint current publication callsite | Samples |
| --- | ---: |
| `Windows::bind` | 339 |
| Constant-bank binding | 153 |
| `Material::native` | 71 |
| Dense 88-word root publication | 64 |
| Lookup binding | 28 |
| Packet mapping-proof capture callsite | 28 |
| Old physical-packet release | 27 |
| New packet identity capture | 20 |
| Hint binding | 18 |

These rows omit smaller callsites. Nested subsets must not be added again: directory partitioning accounts for 113 of the window samples, directory publication for 34, sparse bank publication for 85 of the bank samples, and hint publication for 11 of the hint samples. The 47 samples under `Slot::update` comprise 24 root, 10 bank, 10 directory and 3 hint samples. The last thirteen were formerly ambiguous because their publication calls were inlined.

Private inputs remain under the current run's `cpu-profile-private` directory: `libunwind-kernel-samples-private.txt`, `publication-subowner-frames-private.json`, `publication-subowner-lines-private.json` and `slot-inlined-caller-pcs-private.json`. The bounded source-map helper is `/tmp/zelda-publication-subowners.py`.

## Representation change

`DataPublication::publish_record` accepts a complete immutable dense word sequence with implicit offsets. Roots, memory directories and hint records now lend their existing words directly. A dense physical slot keeps one boxed word shadow. Equal records lend the same address. Changed records compare by position and write only differing words, including clearing any removed tail. The old offset-pair allocation, zero filtering and two-way sparse merge are absent from all three dense consumers.

Sparse banks retain their original ordered immutable input. Bounds and strict offset order are still checked before device qualification or physical publication. An unchanged value is compared directly with the current shadow. A changed value fills the selected slot's reusable boxed scratch block and performs one ordered merge with its current word prefix. Only the current block and count describe a value. The other block supplies scratch capacity and owns no input, mapping or GPU resource.

Each sparse block contains at most one eight-byte pair for each four-byte physical word. Two blocks plus the native bytes therefore fit the existing `5 * aligned_size + 256` reservation. The 256 MiB store limit is unchanged. Boxed lengths make the bound explicit instead of assuming `Vec::reserve_exact` returns precisely the requested capacity. Rust's official [Vec documentation](https://doc.rust-lang.org/std/vec/struct.Vec.html#method.reserve_exact) permits the allocator to supply extra capacity. Scratch grows only when a later validated nonzero-word count exceeds that block's current capacity.

The recycler distinguishes dense and sparse storage shapes within the original size class. Both share the same charge, pressure reclamation and bounded retirement checks. A full optional store still uses the original ordinary shader-data reservation. Its initialization runs synchronously from the borrowed input through the same zeroing producer, so no owned temporary vector is needed solely to satisfy an asynchronous closure bound. The returned private slice and physical completion ownership are unchanged.

`roots::disjoint` now stores two scalar events per nonempty admitted window in one sorted vector. A heap selects the covering original range with the largest end and then the earliest original ordinal. This is the same ordering as the prior `BTreeSet<(Reverse<end>, ordinal)>`. Permission counts still change at every original start and end. Shorter expired ranges cannot outrank the current live maximum and are removed when they reach the heap top. Coalescing still requires the same original owner, equal access bits and adjacent guest coverage. A gap, changed owner or permission boundary remains visible.

## Authority and validation

All producers here borrow immutable private payloads or already-resolved directory records. This change does not extend a guest-memory observation period or replace a mapping witness. Current `StagePacket` descriptor and pointer receipts remain separately admitted. Guest constant banks, late qualifiers, source faults, writable indirect C0 production and whole-bank read hazards keep their existing paths.

A physical slot is rewritten only after the original Buffer has no other strong owner and the existing mapped epoch write lock admits the update. Recorded and submitted Spans retain the Buffer through physical completion. Equal content is not a retirement proof. Device checks, zero initialization, removed-word clearing and fallback behavior remain explicit. No source list, previous packet or guest authority is retained by scratch storage.

Source formatting and `git diff --check` pass. No tests, synthetic workload, build or game were run for this isolated patch. The combined real host build and forest acceptance are owned by the root agent. This receipt establishes the measured source boundary and the removed mechanisms, not a new throughput result.
