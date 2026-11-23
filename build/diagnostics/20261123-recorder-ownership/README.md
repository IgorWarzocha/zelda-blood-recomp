# Original recorder completion without the GPU owner

## Measured owner

The warm Rust 1.100 recordings `20261123T062812.515185Z-performance`
(baseline runtime c6f2e7ae) and `20261123T055557.919588Z-performance`
(candidate runtime 09121f92) have no shader compilation in their ordinary
20.009-second CPU windows. Both used the installed libunwind decoder, original
retained ELF mappings, 199 Hz CPU-clock with kernel samples, and no whole-causal
trigger. Export completed after the owned game exited. No sample-loss or
unmatched-thread rows were found.

| Sample owner | Baseline | Candidate |
| --- | ---: | ---: |
| All CPU samples | 7,960 | 7,561 |
| Native issue thread | 2,102 | 1,991 |
| Preparation thread | 1,169 | 1,094 |
| Recording workers | 765 | 910 |
| Old materialize / current publication | 522 | 697 |
| Native recording issue union | 337 | 320 |
| HostMap harvest | 360 | 307 |

These equal-duration windows contain different work volumes. Sample counts are
CPU ownership evidence, not per-frame cost or blocked wall time. Resident FPS
qualification gives 2.251853924 versus 2.033197573 FPS, so the candidate still
regresses by 9.71% before this change.

The candidate's original NVN procedures include 165 CallCommands samples,
60 EndRecording samples, 206 BufferInitialize samples and 138 BufferFinalize
samples. CallCommands has 76 samples inside `wait_host_once`; this is CPU work
on an actual contended-owner route, not a measurement of time asleep.

## Changed boundary

CallCommands/CopyCommands and EndRecording previously acquired GuestDevice,
then their original recorder, and then the original handle registry. Their only
native-device operation is sealing an already owned Recording into a logical
ordered source. Sealing already uses the retained Context, original mapping
epoch, pending-pipeline checks, and current clock/window publication; it neither
changes mappings nor submits a command buffer.

`nvn::Sealing` lends that original preparation owner without lending its mapping
table or queue. The recorder captures it at initialization. Both old device APIs
and detached completion call the same implementation. The SDK calls now use the
existing recorder route and original handle book directly. They retain the same
child-handle error precedence, exact immutable child Lists, command charge and
refill retry, prefix/context progression, source order, ABI writes and tombstones.

Guest pointer operations remain the existing nonfaulting kernel copies after
bounded CPU admission. The unused generic shared-alias-copy API supplies no
proof for replacing those accesses. No raw pointer or retained guest-object
value was introduced. The companion buffer wrapper change uses the sole original live pool-object map
and existing immutable buffer directory. BufferInitialize/Finalize hold a short
original metadata read lease through directory acquisition and their ABI+directory
transaction. Retirement/remapping retain their existing writer. The current Pool
Arc is cloned under the entries lock, and that guard ends before directory edits.
No admitted address snapshot supplies current object identity. Actual metadata or
directory contention uses the existing vCPU grant handoff; uncontended wrapper
work no longer acquires GuestDevice. Pool mappings, byte authority, observer
revocations, failed ABI-write order and physical allocation ownership remain with
the original owners.

## Validation state

Rust 1.100 rustfmt and whitespace checks passed; touched handwritten source files
remain below 500 lines. No test, synthetic workload, host build or game was run
in the implementation worktree. Root owns the combined real-game acceptance.


## Combined run outcome

See [070141-cpu.md](070141-cpu.md) and [070141-cpu.json](070141-cpu.json).
The new routes are exercised, but the matched run gives 2.038216295 FPS and does
not establish a speedup. The receipt also qualifies newly exercised recorder
CPU pre-admission and separates inclusive scheduler handoff from wall waiting.
