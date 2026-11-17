# Retained image interface preparation

Shader API commit: `7696dd7901ae94d11d450e407f30ab0f50cdcc8d`.
Draft PR: https://github.com/IgorWarzocha/zelda-rust-recomp/pull/166.

The captured source `ac71e1fc6cace6237e0db6f7115f85a6138690d5fb465b9453954ee5b662aa3a`
had an earlier request with seven image groups and 170 hardware samplers. Run13
later needed four image groups and six hardware samplers. Retaining groups
0, 3, 5 and 6 from the earlier request preserves all 23 listed image instruction
sites. After ordinary current normalization, that projection has exactly the
same serialized specialization and compiler key as the later request.

## Exact captured comparison

| Role | Graphics request |
| --- | --- |
| Earlier broad interface | `9faf6bb8d2deed96af4b70e616a9d894d598e4d5f9728876aaab665f45edb923` |
| Later narrow interface | `1f903c5d99b686bdda65db5c0806b7c86a3ec52aef0f1c8c0db13d7220096d0d` |

The metadata prototype independently reproduced both keys returned by the
ordinary Build14 compiler. The broad key is
`1820f143560eadae1b10b2fd81ecc75b342ce93990c1069fbb326ef1fcf4ad2b`.
The projected and later narrow key is
`6241f2b29647d1252433fd3a594666919c9a3af21161ef0defd44ee22e7a4fa8`.
All 262 canonical specialization bytes match. Their SHA-256 is
`6719442f24eeb798fdf87161d430525b4ebdaccdabae38b8ec3ca0a1e5e838b9`.

The projection keeps the original counts, formats, sampler vector and all
nonimage fields. Existing sampled-format and qualified runtime-array
normalization produce the equality. The singleton cube and 3D groups remain
singletons. The later target contributes no value to the projection algorithm.
It supplies the independent equality check only.

proof-summary.json preserves the captured identities, retained typed groups,
full equality result, original receipt hash and implementation hashes. The
larger original receipt remains at its recorded persistent path. Guest source
bytes, sampler handles and SPIR-V are not part of this evidence.

## Preparation policy

`image_preparation_projection` returns at most one optional candidate plus its
retained original group indexes. It accepts Vertex or Fragment sources with
2 to 32 contiguous sampled non-buffer groups, at most 4096 unique source image
sites, and one sampler satisfying the shared hardware runtime-array predicate.
Every group must have a nonempty, duplicate-free instruction list. Every listed
site must exist in the source analysis and accept that typed group. The combined
lists must cover every source image instruction.

The policy visits groups in reverse original order. It removes a group only
when all of that group's sites still have another retained compatible group.
Surviving groups keep their order and receive contiguous stage-local bindings.
A runtime image group must remain, preserving the runtime sampler directory
route. Every other specialization field stays unchanged. An already minimal
interface returns no candidate.

The candidate receives its ordinary `compilation_identity`. The API reads no
queued words and performs no compilation, persistence or installation. Coverage
does not establish future handle membership. Live product selection still
requires exact canonical matching and ordinary descriptor and resource checks.
The NVN startup consumer is separate work.

The policy uses the existing `preparation/image_family.rs` module and the
`preparation.rs` export. The compiler identity owner already excludes both
preparation-only files. This change adds no identity exclusion, changes no
emitter semantics and should retain the Build14 compiler identity.

## Validation status

The source-only metadata prototype matches the real Build14 broad and narrow
products. Rustfmt, scoped diff checks and the 500-line limit pass for the new
API. The largest modified source file is 341 lines. Its additional
`Source::analysis` eligibility checks have not been executed yet. No build,
compiler, GPU or game invocation has been performed for this API. Generated
hypotheses, checked artifacts and installed pipelines remain separate states.
