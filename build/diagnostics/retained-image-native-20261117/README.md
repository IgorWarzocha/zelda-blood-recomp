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
are below 500 lines; the largest has 270 lines. No compiler, build, game, GPU or
synthetic fixture was run for this checkpoint. There is no new runtime coverage,
forest loading, performance or first-visit acceptance claim yet.

This change is NVN preparation ownership only. The existing compiler identity
owner hashes Ampere emission and shader serialization, not NVN startup policy;
this patch introduces no identity exclusion and does not alter emitted code.
