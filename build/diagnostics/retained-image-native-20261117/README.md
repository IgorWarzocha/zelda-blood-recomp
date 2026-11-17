# Native preparation for a source-checked image projection

Source checkpoint: `5316417fe8f03c77a1638ae51c68cdfbcabb90db`.
Persistent branch: `perf/retained-image-native-20261117`, stacked on CPU preparation
commit `7788bcd2675d7b25f82fe6d7fca5dcdd4cc5da02` (PR171).
The shared shader API is PR166, including its fault-capture exclusion.

## Why this phase exists

A checked CPU artifact is only one prerequisite of a native graphics pipeline.
The earlier captured source proof showed that one projection of a previously
observed seven-group interface reproduces an actual later four-group request.
The native consumer now combines that exact stage hypothesis with the original
observed draw's fixed, vertex-fetch, attachment and shading state.

The historical proof is preserved on branch
`investigation/run13-interface-projection-20261117`, commit
`4729af62c62247c6944403ccc5e196ce9a9d969a`, in
`build/diagnostics/run13-interface-projection-20261117/projection-proof.json`
(SHA-256 `22e7d66468096d702e730787809ea8a47b872892662bd25af7a6adb193c6f2d8`).
PR166 retains its compact source-side basis.

| Captured relationship | Identity or value |
| --- | --- |
| Source | `ac71e1fc6cace6237e0db6f7115f85a6138690d5fb465b9453954ee5b662aa3a` |
| Earlier broad request | `9faf6bb8d2deed96af4b70e616a9d894d598e4d5f9728876aaab665f45edb923` |
| Later actual request | `1f903c5d99b686bdda65db5c0806b7c86a3ec52aef0f1c8c0db13d7220096d0d` |
| Retained original group indexes | `[0, 3, 5, 6]`, covering all 23 image sites |
| Historical matching canonical key | `6241f2b29647d1252433fd3a594666919c9a3af21161ef0defd44ee22e7a4fa8` |
| Compiler for that key | `7eb1a50c17dfcf2fd3fb98fa516dce5ef413e7e449db5ada79f709d13c4b5089` |

Those identities are evidence, never production predicates or preferred ordering.
The historical metadata screen had 1,067 eligible requests across 76 sources,
with this source ranked 53. It did not execute the production Source::analysis
eligibility check. Current counts, canonical keys, native candidate rank and
actual admission/installation must come from a build using the new consumer.

## Owned preparation flow

Exact retained draw work finishes, installs and joins before any image-projection
derivation or driver submission. While exact work runs, the catalog retains only
the observed record path, checksum and stage-request links.

The catalog resolves each unique request under current device facts and invokes
the shared source-coverage API. It retains one projected canonical interface per
eligible constructor, then associates it with observed draw states. Source order
is deterministic; each source receives a turn, with its interfaces and observed
states also interleaved. The first interface/state of every source precedes more
alternatives from prolific sources.

Each attempt authenticates its original draw record and stage link, re-derives
the current projection, checks its canonical identity and retained groups, and
loads all current artifacts through the ordinary checked compiler store. Only
one stage changes. Ordinary native plan/key construction retains every remaining
stage and every observed fixed/fetch/attachment/shading field. Already-installed
keys and repeated keys need no new driver job.

Image projections have an independent 256-submission quota and 30-second native
admission budget. Metadata resolution time is reported separately. The existing
vertex-layout phase retains its own quota and deadline. Both phases share the
same optional preparation owner, with one outstanding job; no new pipeline or
artifact cache is introduced.

Budget expiry cancels an unadmitted optional request. Session drop joins any
raced or admitted driver call with its original whole-call credits. Only the
owner-installation callback inserts the ordinary native key. Hypotheses do not
call `remember_live_request` or persist whole-draw observations. The existing
first real consumer owns request persistence, resources and execution proofs.

## Receipts and validation status

The inventory reports source/interface counts, generated hypotheses, rejection
classes and a deterministic work digest. Individual hypotheses retain record,
source, constructor, canonical identity and source/interface/state ranks. The
phase reports attempted and checked products, already-installed and duplicate
keys, queued work, observed admission, owner installation, unavailable products,
checked-but-unsubmitted work, cancellation and unattempted deadline/quota work.
Selection and generation never mean preparation succeeded.

Formatting and `git diff --check` passed. All seven touched handwritten files
are below 500 lines; the largest has 270 lines. The initial source checkpoint
was published before integration or runtime validation. Actual Run19 startup
evidence now follows; there is still no forest-loading or performance acceptance
claim from these preparation receipts.

This change is NVN preparation ownership only. The existing compiler identity
owner hashes Ampere emission and shader serialization, not NVN startup policy;
this patch introduces no identity exclusion and does not alter emitted code.

## Run19 observed startup preparation

The integrating owner built and ran source
`7f414ce0d39e9f7890719fd392ea6f7b856f5388`, with the same runtime binaries as
Build18 (`d0987a8812c88a89714494b12b15332a5413168e`). Run directory:
`20261117T044052.798783Z-performance`. Host SHA-256:
`c9b4a278c6176daca8c9b294485d3b6f8a7eacb1986815e043fc79646078bf61`.
Compiler identity remained
`83efc967a97a79c94878897a27ab3b5841a551d2d6b669d1d854ea87e503630c`.

`run19-preparation.json` retains the authenticated run metadata, exact source
and product join, and startup log prefix through its completion marker. That
prefix is 1,952,017 bytes / 7,170 logical lines, SHA-256
`f0f00d40573edc5b777664797e33eaa5b19420e4dc72f37ce01e8c86fec9dd38`.
It deliberately ends before later gameplay and is not a final-run log hash.

| Phase | Observed result |
| --- | --- |
| Exact graphics CPU work | 3,244 checked warm artifacts, 3,246 ms |
| Projection CPU inventory | 3,244 examined, 1,169 eligible requests, 89 sources/interfaces |
| Projection CPU products | 89 selected/attempted; 57 checked warm, 32 compiled, zero unavailable or unattempted; 2,034 ms |
| Projection native inventory | 1,926 records, 1,254 distinct stage requests, 78 eligible sources/interfaces, 466 hypotheses |
| Native metadata resolution | 7,268 ms, separately from the admission budget |
| Projection native work | 323 checked products, including 226 exact keys already installed and 97 newly submitted/admitted/owner-installed pipelines |
| Native deadline | 143 unattempted, zero unavailable or cancelled; 30,193 ms, 256-submission quota not reached |

The historical `ac71e…` target now has ordinary canonical key
`c47442dd59a81c90557e0a2cc3e29e1bb1c94665d3c362d641157ea662f65666` and fingerprint
`092a2667a279f7c9f8103297f98cc30d4574e6208678dfcff7155cf37479db14`.
The source-checked CPU projection was rank 62 and checked warm. The receipt
independently replays the actual schema-3 migration/device normalization of its
earliest constructor, retains `[0, 3, 5, 6]`, and reproduces the exact canonical
bytes of the later actual schema-4 request. It authenticates the cached artifact
and recomputes the original/native source identities without compilation.

The whole-draw candidate from prior record `6908f362…` was native rank 123,
source rank 54, state rank 2. Line 6009 explicitly reports its ordinary key
already owner-installed. The receipt authenticates that prior record and the
later `d8f93de8…` actual record: their other two stages and complete remaining
state payload agree. All five native states for this source reached checks.

This is actual checked readiness in the accumulated warm inventory. It is not
evidence of a new first-visit install for this historical target. The 97 new
owner installs establish that the consumer performed native work, but do not
establish later gameplay consumption or saved frame time. The 143 candidates
beyond the deadline remain explicitly unprepared by this phase.

`capture_preparation.py` can regenerate this bounded receipt from the completed
startup prefix and existing authenticated source store. It performs no compiler
or GPU invocation and emits no raw original code or SPIR-V.

## Run19 required work and unresolved lookahead roles

The stopped-run dependency receipt is `run19-live-dependencies.json`, generated
by `capture_live_dependencies.py`. All 18 explicitly queued required graphics
jobs in this run reached owner-installed READY. Selected late required job
3331902, 98,465 words, served `DRAW_IDX` queue `0x134133020`, submission 131650,
command 20443. It returned successfully after 645 ms and reached READY.

Jobs 3073968 and 3073969 (131,508 and 133,454 words) were originally queued by
optional live lookahead while required job 3073965 served submission 131424,
command 31113. Their later worker failures occur during the bounded run teardown,
with no successful return or READY recorded for them. They are separate from
the required jobs above.

**Optional origin does not prove that a job remained unclaimed.**
`require_anticipated` can silently match a later exact consumer, set `claimed`
and promote its atomic priority. `CompilationWait.ordered` describes admission
ordering and does not expose that required bit. The queue/wait records cannot
establish whether either job was later adopted or was a current dependency.

These two IDs have no recorded stage, source, recipe or full native key, and
this run did not enable the private lifecycle recorder. Their word totals
cannot establish an exact prepared-inventory match. The queue construction does
require checked CPU stage products and an exact native key absent from the
owner cache at reservation; it supplies no more specific coverage claim here.

Run19 retained `visual-failure`, with runner exit 0 and no forest/gameplay
verification. The integrating owner visually observed region title, minimap,
hearts and Talk UI over the still-white world during its bounded continuation.
That observation establishes later scene progress, without attributing the
white world to exposure, these waiting jobs or a particular shader.
