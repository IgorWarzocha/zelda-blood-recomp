# Ordinary CPU comparison with recovered native stacks

The added recording-worker CPU is in the new physical-publication path. In the
matching 20-second samples, its packet owner grows from 504 to 824 samples, while
all recording workers grow from 751 to 1061. The remaining worker samples fall
from 247 to 237. Native recording on the issue thread is 330 samples in the
baseline and 324 in the current run when the old and new entry points are
counted as a union. This is an ownership finding, not a claim that worker CPU
alone explains the displayed-FPS regression.

## Qualified captures

| Property | Matched baseline | Current |
|---|---|---|
| Run | `20261123T050042.566941Z-performance` | `20261123T045140.793760Z-performance` |
| Runtime | `c6f2e7ae` | `61bd1e73` |
| Source with profiler tools | `6ad1bc064d5783a522c8fa7fd7131944c8ca9771` | `71e1bcd7563e6bccf23f826fd3a6d9169fa92030` |
| Sampling duration |20.008475151 s |20.009998323 s |
| All CPU samples |7,811 |7,777 |
| Issue-thread samples |2,112 |2,024 |
| Preparation-thread samples |1,176 |1,123 |
| Twelve recording workers |751 |1,061 |
| Kernel and kernel-module samples |1,548 |1,507 |
| RADV samples, all threads |85 |150 |

Both recorded the real forest with the same 199 Hz PID-scoped `cpu-clock`
configuration, including kernel execution and 16 KiB DWARF stack snapshots.
Whole-causal capture was neither configured nor triggered. Both runners ended
normally. Exports began only after the owned runner closed. The original
capture metadata records exact process incarnation, source, host ELF, loaded
maps and enable/disable acknowledgements. No lost-event records or malformed
sample rows were reported. Every new sample key matches its original direct-IP
export; there are no unmatched rows.

The samples cover equal wall-time windows, not equal draw counts or completed
guest frames. The normal FPS window precedes sampling. CPU-clock sampling does
not measure blocked time or establish the critical-path latency of parallel
workers. These ordinary captures must not be mixed with the earlier causal
captures, whose material-footprint diagnostics added preparation work.

## Recovered ownership

Each number below counts a sample once when the named owner is present in its
recovered stack. Different rows can overlap. The native-recording row is an
explicit union, including `Compiled::build_streams`, native stream recording,
region preparation and all retained-tape preparation/recording entries.

| Owner and thread family | Baseline | Current |
|---|---:|---:|
| Packet materialization/publication, recording workers |504 |824 |
| `Source::seal`, recording workers |120 |113 |
| Native-recording union, issue thread |330 |324 |
| `Coherence::capture_gap`, issue thread |510 |464 |
| `HostMap::harvest`, issue thread |378 |348 |
| Kernel `do_pagemap_scan` chain, issue thread |251 |228 |

Counting only `Compiled::build_streams` would suggest a false halving:
328 baseline versus 159 current. In the new executable,164 other samples carry
the tape-prepare entry and one carries only the tape-record entry. Tail calls
and inlining separate those visible scopes; the union preserves them.

The current 228 PAGEMAP_SCAN samples all reach
`NativeWatch::harvest -> HostMap::harvest -> observe_cpu_range -> cpu_source_status_observed`.
Of these,223 reach `Coherence::capture_gap -> Resources::capture_issue_input`:
185 then carry `qualify_gpu_gated_draw`,28 carry the issue-prefix flush path,
and 10 carry the prefix/pump path. Five instead reach queued descriptor-word
reads through `BoundSelector`. These are sampled CPU observations, not counts
of ioctl invocations. The original guard-bound harvest owner is the relevant
place to remove redundant scans while preserving dirty history.

The resident owner mapped all 152 distinct publication-frame PCs against the
exact retained ELF, subtracting one from return PCs before line attribution.
Among 824 current publication samples, disjoint callsite groups include
Windows 339, banks 153, material-native 71, dense-root publication 64, lookup 28,
packet mapping 28, packet destruction 27, identity 20 and hints 18. Other sites
remain outside this abbreviated list. Nested work includes `roots::disjoint`
113, directory publication 34 and hint publication 11; these must not be added
to the disjoint groups. Named publication monomorphs contain 85 sparse-bank
samples and 64 dense 88-word root samples, a 149-sample union.

`Slot::update` contains 47 inclusive samples,34 of which are direct leaves.
Dense roots account for 24 inclusive/15 direct; sparse banks 10 inclusive/9
direct. The other 13 inclusive calls are inlined Windows 10 and hints 3. The
coordinated window-proof and dense-record changes therefore address reached
publication owners, rather than assuming every update is sparse C 0 work.

## Why the first stack export was unusable

The original system perf 7.2.11-1 was built with libdw and without libunwind.
It resolved host leaf symbols but returned no frames for 3,891 of 3,901 current
host samples. All 3,901 sampled host PCs have a covering FDE in the retained ELF.
A bounded verbose decode exposed a one-page module-base displacement: the
executable PT_LOAD has `p_vaddr - p_offset = 0x1000`. For a concrete hash leaf,
the correct ELF PC is `0xb85dba`, with CFA `RSP+96`; the displaced address selects
another FDE using `RSP+16`. The actual return address is well inside the original
16 KiB stack snapshot. A larger stack capture was not the required fix.

The exact official perf source was built unchanged with its supported
libunwind backend. The same raw record then recovered
`hash_one -> Hazards::dependencies_iter -> record_op -> Slot::record -> record_owned -> Compiled::build_streams`.
The implementation and build configuration come from the official
[Linux stable v7.2.11 source](https://github.com/gregkh/linux/tree/a2de78ee6ed8bf8cd99d177c74865a6e8c3cb6ea/tools/perf),
including its [libdw module reporting](https://github.com/gregkh/linux/blob/a2de78ee6ed8bf8cd99d177c74865a6e8c3cb6ea/tools/perf/util/unwind-libdw.c)
and supported libunwind path. No recorded symbols, raw stacks, host binary or
decoder source were patched.

| Family | Baseline samples with at least two frames | Current |
|---|---:|---:|
| Issue |2,111 /2,112 |2,017 /2,024 |
| Preparation |1,176 /1,176 |1,122 /1,123 |
| Recording workers |751 /751 |1,061 /1,061 |

All host samples in these families now have at least one frame. Six current
issue host samples remain leaf-only; every preparation/worker host sample has
a caller. Other threads still contain 154 baseline and 158 current samples with
no frames, mostly outside the host ELF. This report does not infer owners for
those missing stacks. All recorded core-kernel leaf PCs resolve with the matched
kernel ELF. Inlined ownership is attributed only where retained-ELF line
information supports it; absent standalone function frames do not exclude work.

## Installed analyzer and retained evidence

The installed analyzer is
`/home/igorw/.local/opt/zelda-tools/perf-7.2.11-libunwind/perf`, with the distinct
link `/home/igorw/.local/bin/perf-zelda-unwind`. System perf is unchanged.
SHA 256: `1eef5486333efae96ee7802ed84a271759fe1da520351bb9f4766d80beb045dc`.
Its official tag, commit, tree, clean-source receipt, four-job build flags,
package versions and installed hash are in `decoder.json` and beside the
installed executable. No system packages or global perf settings changed.

For the existing collector, select that executable with `--perf-decoder` and
`--perf-unwind-style libunwind`. Automatic kernel selection was verified on an
exact recorded kernel sample without symfs or an explicit kernel argument;
no new collector option is necessary. The selected kernel is
`/lib/modules/7.2.11-zen1-1-zen/build/vmlinux`, resolving under `/usr/lib`, with
build ID `271ba7d95a69bf1f16567e17902f3db2c38217df` matching both recordings.

Both full offline exports used the exact retained host ELF and 90
build-ID/size/mtime-qualified library links in a private symfs. That isolated
layout needs explicit `--vmlinux` to select the matching kernel. Complete
outputs are `cpu-profile-private/libunwind-kernel-samples-private.txt` with
adjacent command/hash/exit receipts in each original run. The earlier libdw
exports and raw recordings remain unchanged. The bounded parser, recovery
receipts, per-PC publication map and full aggregate remain private beside the
captures; `comparison.json` retains only the qualified aggregate.

No game, synthetic workload or runtime source change was made for this
analysis. The publication and guard-bound harvest owners are implementing the
reached fixes as a combined batch; only its subsequent ordinary real-game run
can establish player-visible recovery.
