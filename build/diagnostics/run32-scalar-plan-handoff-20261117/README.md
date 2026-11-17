# Scalar input coverage within one attempt

## Observed boundary

The closed Run32 focused trace recorded Compute source
524b8fc720db4a785deec3f6d2f8b2f82c934bc10bc43b5dacfae591c65ecef9,
program serial 44578. Its native-global/logical-plan intervals were 27.788813 ms
before a blocked cursor 17 and 40.405800 ms on a later attempt. That later attempt
recorded native dispatch 0x9 with groups [169, 1, 1] on owner 1/generation 315920.

The trace reached its 262144-record cap after about 1.62 seconds: zero complete
frames, 17118 dropped records, zero missing GPU results. The existing analyzer
correctly reports incomplete capture. These are explicit phase intervals, not
a whole-frame profile. They do not isolate the repeated scalar coverage work
from other global planning, or explain Run31's 145–157 ms draws.

## Change and ownership

An unsuccessful CPU scalar read could construct the same queued coverage four
times: to collect CPU bytes, enumerate missing ranges, check completed coverage,
and collect CPU bytes again. This change derives bytes and missing ranges from
one initial Plan, then builds a fresh Plan after the existing capture attempts
and derives both final coverage and bytes from that snapshot.

The final rebuild is unconditional. Concurrent frontend/catalogue updates and
completion publication therefore still receive fresh mapping, source and
ownership selection, even if this attempt made no capture. The first Plan's
hole list cannot authorize bytes. A new hole keeps the original native-pointer
fallback and retry; no new unavailable outcome or successful value is invented.

An already complete CPU input still takes one Plan. Initial unavailable errors
retain their fresh coverage retry. Immutable CPU parts, retired-GPU rejection,
HandleInputs checks, pointer-read versions, physical lifetime and fault guards
keep their existing owners. No Plan or verdict survives this read attempt.

## Validation boundary

Source commit 9e3ee7fbd8f24d5776d2d5b49dcddd21cd8778ab changes three NVN files.
The actual Run32 versions of those files equal the source base. Rustfmt and
diff-check passed; no build, compiler, game, profiler or tests were run by this
agent. Root owns review and subsequent real-run validation. This receipt claims
fewer repeated constructions by source, not a measured FPS or forest fix.
