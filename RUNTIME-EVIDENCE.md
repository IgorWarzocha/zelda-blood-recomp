# Runtime evidence

Updated 2026-11-14 UTC. This is a curated public handoff for implementation
agents, not a raw log archive. Times below are seconds since each run started.
The full captures remain private under `build/diagnostics/<run-id>`.

## What works and what does not

The movie, title menu, save selection and load confirmation have been inspected
in the running game. The title runs at about 21 to 22 guest FPS and save menus
at about 13 to 14 FPS on the desktop. These are observations, not an isolated
before/after comparison. Neither full-speed 60 FPS nor playable forest gameplay
has been established. Black loading frames and presentation counters are not
gameplay acceptance.

The desktop has a Ryzen 7 5800X3D with 16 logical CPUs and about 32 GiB RAM.
Runs use an aggregate allowance of 12 logical CPU equivalents, not a single-core
cap. Replay, completion and guest threads have been observed on different cores.
Low aggregate CPU and GPU utilisation does not identify the frame-critical wait.

## Tested revisions

| Run ID | Runtime revision | Result |
| --- | --- | --- |
| `20261114T143306.947191Z-load` | `8d045f643dcb24778537032ee73d15185aefadc7` | Real `SIGABRT` in `guest-page-visi` during forest loading, around 740 seconds. |
| `20261114T145103.429995Z-load` | `de27fa900e7d9009e199df6ecd27543fffbcffd4` | Runner-requested `SIGINT` at 203 seconds after a visual watchdog failure. Not a game crash. |

Both revisions passed the combined release build of `host` and
`prepare-shaders`. Their checked compiler identity is
`7d9a8de6594c977932f3541e8e514b312cdb9ce4bc6bdd5b1e84d2886856a59c`.
The later runner fix `00096cb` has not yet been exercised in a game run.

### Real forest-loading crash

In the first run, preparation finished at 457 seconds and the first guest image
was presented at 467 seconds. Continue, the top Kokiri Forest save and Load were
selected. A loading triangle appeared at 624 seconds, followed by black output
at 634 seconds. Required shader work and queue progress continued before the
crash. The run slice recorded zero OOM and OOM-kill events.

The decisive original-cause excerpt is:

```text
executed native Ampere access has no coherent resource:
stage=Fragment
source=a58d09e2a2321f3eec03ba4f64b4aaf751be0060971903d91fd9c68125cef5a1
misses=16575 first_address=0x1af9c8050 native_site=+0x90 access=0x1 bytes=4
command outputs/completion not published
```

This failure also occurred before the latest optimisation batch. Do not interpret
those optimisations as a fix for it.

The bounded source trace distinguishes guard coverage from pointer authority:

- The root table at `0x1af9b6540`, size `0x40`, is covered by a final mapped span.
  That does not establish valid original-generation scalar bytes.
- An earlier admitted eight-byte readback at `0x1af9b6550` belongs to submission
  24471. The failing path is submission 24565. Reusing the earlier command's
  scalar is not justified by equal addresses or backing identity.
- The failing path rejects scalar words at offsets `0x0`, `0x8`, `0x10`,
  `0x18` and `0x20` of that table. Each has eight bytes of uncovered GPU-owned
  source. The original CPU-source status is `NativeWrite`, not a mapping or
  canonical-version mismatch.
- Immutable queued CPU data, retained historical checkpoints and checked
  command-local GPU readback are already attempted. No sound owning fix was
  established by this trace alone. Current RAM or a mapped guard span cannot
  substitute for the missing original generation.

### Warm-cache run and watchdog defect

The second run had 70 warm compute requests and 594 warm graphics artifacts,
with zero graphics rebuilds. Preparation took about 1.1 seconds and the first
guest image appeared at 13.5 seconds. This is not evidence that smaller compiler
budgets improved cold compilation throughput.

After Load, the triangle appeared at 134 seconds and black output at 144 seconds.
The runner advertised a 240-second interactive transition allowance but reverted
to its 60-second startup allowance after the triangle disappeared and no tracked
compile was active at that sample. It interrupted the game at 203 seconds while
queue work was still progressing. Commit `00096cb` retains the existing
240-second transition allowance after the indicator clears. It does not fix
rendering or establish that the game would have reached the forest.

## Changes already integrated

PRs 35 through 42 are merged. Their source-analysis, immutable-product sharing,
packet-closure indexing, compiler reply draining and required-compute parking
changes are present. Do not recreate parallel mechanisms for those boundaries.

Subsequent local changes include scheduler priority batching and live-thread
indexing (`c999671`), Vulkan view-owner and retirement indexes (`4c417a6`), packet
root-recipe sharing and single-pass shadow reclamation (`650541c`), supervised
preparation progress and terminal-failure propagation (`53c9508`), and shared CFG
proofs and barrier sites (`074cf55`, `8d045f6`).

The later build includes smaller enforced initial compiler budgets with the
original larger allocation-failure retry ceiling (`e877919`) and exact recording
membership for the opt-in BDA ledger (`de27fa9`). The warm-cache run did not
establish higher cold-job concurrency or an FPS gain from either change.

## Evidence-sharing boundary

Keep this file current when accepted evidence changes. Include the tested
revision, compiler identity, warm/cold distinction, actual termination cause and
short decisive excerpts. Separate observed behaviour from proposed mechanisms.
Keep unresolved failures visible when reporting local successes.

Do not commit raw `game.err`, GDB dumps, shader words, disassembly, guest register
dumps, memory snapshots, generated guest code, saves, screenshots, package files
or private patch manifests. Text format and small size do not make those safe
to publish. Guest virtual addresses and source digests above identify a failure
without distributing guest instructions or content. Retain full captures locally
and share only a deliberately reviewed, minimal excerpt when needed.
