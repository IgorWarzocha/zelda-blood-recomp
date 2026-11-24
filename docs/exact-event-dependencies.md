# Exact event dependencies (PR #337)

## Ownership

The logical event word is admitted with its direct pool, exact physical address and mapping incarnation. Every native SET/ADD is still executed exactly once at its original location. Before any cross-queue wait can use a proved value, current raw authority, mapping, pool, guard and accepted timeline must agree. A pending value can nominate a producer cut but cannot satisfy the wait. Unknown ADD retains its accepted identity without predicting bytes.

A source event atomic has its own linked program boundary. The native issue path carries that position through query reductions, probe commands, texture acquisitions, mapped uploads and timestamp epoch insertion. The graphics timeline advances at distinct event boundaries and at the final accepted tail. Multiple VkSubmitInfo2 groups are passed in one vkQueueSubmit2 call. A terminal event may lend the tail signal; a real terminal wait retains its own ordering. An exact point gets a prefix fault snapshot when additional shader work precedes it; a later suffix cannot lend its fault verdict backwards. Full-batch program, query, mapping and transfer owners still retire at the final receipt. A failed submission publishes no event point.

Vulkan reference: [synchronization and submission order](https://docs.vulkan.org/spec/latest/chapters/synchronization.html), [vkQueueSubmit2](https://docs.vulkan.org/refpages/latest/refpages/source/vkQueueSubmit2.html).

## Ready work and CPU observations

- Qualifying SDK sync waits and event waits retain dependencies at their original first consuming positions. Consecutive same-timeline waits at one position share the maximum value without changing the individual comparisons. A pending producer cannot hold earlier ready work. Long native lists yield at bounded ready cuts.
- Live sync/fence observers keep their original completion boundary; superseded unobserved issues may retire together. A wait-only cut carries the exact original dependency to the next native consumer without an empty submission. Pending mapped uploads still need their original transfer and receipt.
- SDK GetValue may return a proved scalar only after the exact atomic and prefix verdict complete. For an unknown mapped ADD the recording emits a four-byte compute-to-host release. The observer waits outside the SDK owner, then requalifies the original word and copies its actual four bytes under current guard and raw authority. Neither scalar path publishes the guarded page. Unknown unmapped values retain actual canonical publication.
- Deferred SDK CPU SET/ADD retains the original EventWord across publication, never re-looks up an SDK object by an address that could have been reused, and returns immediately after its successful canonical atomic. CPU writes, image aliases, copies, remaps, pool retirement and later writes revoke the relevant proof.

## CPU producer integration

PR #337 incorporates the original #331 and #333 work. Do not stack either
branch on top. Actual blocked reads nominate exact report fragments. A
recorded programme proves their final writes and excludes later touches. Its
latest qualified report cut releases the fragments together before the
remaining device work. Ordinary raw reads keep their existing tail release.

A report point uses the qualified RADV marker or an actual Vulkan timeline
signal in the same queue call. Its prefix fault snapshot and host visibility
are separate from physical retirement. Each direct fragment retains its own
release identity and observation. Coalesced alias intervals split at the
point's original coverage, so an adjacent unreleased byte cannot borrow it.
SDK scalars and predicates can use the same exact observations. Unmapped,
converted or unproved bytes keep the original publication path.

The [independent raw publication lane](native-raw-guard-qualification.md)
commits ready pages without the graphics SDK owner. It rechecks the guard,
writer and every live release under the original address space and authority.
The thread that copies the bytes acquires point readiness itself. A writer
revokes overlapping exact releases before submission. The full tail alone
retires the command, query and backing owners.

## Qualification

The Rust 1.100 releases at `d1fb0d9d` and `1f2172fd` used the same original
Rust-native guest, warm profile, FSR Quality and private Gamescope. Both used
the four-pulse Load route, reached recognisable Kokiri Forest and exited with
host and display statuses zero. Original NVN work ran on the native Vulkan
backend with RADV 26.2.5 on GFX1201.

| Matched 12-second Load captures | Separate report cuts | Coalesced report cuts |
| --- | ---: | ---: |
| Actual host marker primaries | 814 | 57 |
| Linked body primaries excluding markers and enqueue companions | 24,860 | 23,901 |
| Successful Vulkan queue calls | 2,104 | 1,989 |
| Event prefixes lent to later submitted bodies | 255 | 257 |
| Completed guest presents | 26 | 26 |

The captures `20261124T125658.278022Z-performance` and
`20261124T130351.030706Z-performance` dropped no records. Coalescing cut
marker primaries by 93%. The body and queue counts describe those windows.
They do not imply identical command streams or a frame-rate win.

The first capture confirmed 19 distinct guards released ahead of the physical
tail, including 12 already-waiting native reads. The matched coalesced window
had no blocked point loans, so it could not decide whether the lean path
retained this benefit. A broader lossless 18-second Load capture on the same
coalesced release, `20261124T130718.149675Z-performance`, confirmed six such
guard releases, including three already-waiting native reads. One 112-byte
report point served five actual guard releases while five original programmes
and seven commands remained after its boundary. The capture recorded 90
marker primaries and 4,017 detached raw copies. Ready-to-commit p95 at the
detached lane was 0.550 ms.

The original event points and early report publications both ran on this
route. The native marker path was selected. The portable fallback, later
shader faults and every event or fence variant were not exercised here.
The traced rate stayed near 2.2 FPS, well below the gameplay target.
