# Retirement pressure progressed; later native input ownership failed

Run `20261116T225751.934518Z-performance` used frozen source `6949a14a`
and host SHA-256
`0393df1600b70b75385dafef7f0b3153153061a8d461399d88e9a181906a1502`.
The parent operator confirmed the save Load dialog before accepting it;
`root-input-events.jsonl` is identified by hash in the companion receipt.

## Pressure-policy acceptance

Line 61767 reaches the same 15 MiB physical-minus-logical gap that repeatedly
yielded in build6b. The new owner accounting explicitly reports
`retiring_bytes=0`, and the operation proceeds through the existing protected
working-set allowance. This establishes that the previous fixed gap was not
pending image retirement at this boundary. Its exact live allocation owners
are still unidentified.

The admitted working set then grows and the normal LRU advances through
2,048 evictions. Line 61821 yields once with **6,744,065,536 bytes of actual
retirement debt**. A subsequent budget record at line 61835 shows that the
entire accounted excess has drained, while new uploads and allocation work
continue.

| Quantity | At the genuine retirement yield | After completion/reclamation |
| --- | ---: | ---: |
| Logical bytes | 15,055,622,912 | 15,090,433,536 |
| Physical bytes | 21,815,417,088 | 15,106,162,176 |
| Physical minus logical | 6,759,794,176 | 15,728,640 |
| Excess beyond the live 15 MiB gap | 6,744,065,536 | 0 |

The stopped log contains only one physical-retirement yield. It exercises
both required decisions: progress with protected live owners and no debt,
and real completion/reclamation when debt exists. This supports the bounded
pressure-policy fix independently of the later draw failure. It does not
establish forest rendering or whole-area readiness.

## Later failure

Line 61854 starts a VK draw-failure report for a direct mesh draw with
groups `[1, 1, 1]`, a 128-by-128 target and 32,554 image descriptors. Its
stage is `record_or_submit`, error `Missing`, pipeline `0x2b2`.
Preflight and descriptor allocation had therefore already returned success.
The complete generic dump contains no missing image/view/sampler/packet-buffer
record. Native BDA input declarations are not part of that dump.

The terminal context identifies queue `0x134133020`, submission 88394,
command 868 (`DRAW_MESH`), ending in `Renderer(Missing)`. Its pending-source
ledger is empty. The process exits with the original `SIGABRT` (`-6`). This
is a different failure from build6b's CPU visibility deadline.

## Source-proven ownership gap and follow-up repair

`native_shader.rs` admits global/constant buffers before typed image
resources. Its immutable direct bindings share the chunk cache with
`textures/upload.rs`, whose larger image ranges call
`readonly_storage/chunks.rs::copy_immutable_source`.

Ordinary native input admission places evicted chunk IDs in the entire
draw's transient list. The nested texture-copy helper instead used a private
list and destroyed those logical IDs immediately after its own copy. It
could therefore remove a buffer still named by an earlier prepared shader
stage. Keeping the upload copy alive through its physical completion is
insufficient: the prepared draw may record in a later prefix.

The follow-up source repair enters one immutable-input scope for native
graphics and compute and records the exact chunk IDs returned as direct
immutable shader bindings. Matching nested copy evictions join that
operation's existing transients before preparation or copy errors propagate.
The scope transfers those IDs to ordinary cleanup after recording, suspension
or failure; renderer failures retain the original teardown ownership.
Copy-only evictions keep their existing final-copy retirement path, including
inside native preparation, so a broad image catalogue does not retain its
entire streaming staging set. Empty scope metadata keeps its capacity for
reuse. No cache-content proof, source authority, budget or completion gate is
relaxed.

An error-only `native_accesses` record now identifies a missing buffer's
logical ID, offset, size, stage flags and write intent. The run did not print
that missing ID, so the specific failing buffer's connection to the proven
nested-copy gap remains an inference awaiting the next actual run.

Cloud source checkpoints are `7c0f4d8` plus `474a760` (NVN ownership and
exact selected-chunk scope) and `f630757` (VK error context), exported
separately for desktop publication. No source or evidence was added to the
pressure branch while the parent split its PRs.

## Evidence limits

The companion JSON contains exact selected log lines, input/log hashes and
byte arithmetic. It omits the repeated 174,000-line descriptor dump, native
handles and raw payloads. No current-driver execution fault, missing image
owner or forest scene is inferred from `Renderer(Missing)` alone. The
investigating agent performed no build, game launch or debugger inspection
for this run; the parent owns actual acceptance.
