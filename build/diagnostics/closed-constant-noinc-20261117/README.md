# Closed immutable C1 targets across bare NOINC transfers

Runtime checkpoint: `5add6c4f4358fb2cf677a6b1501e8d41e3b6f080`, PR 159.
This receipt records read-only inspection of actual Run11 and Run12 sources,
retained requests, and stored optimized artifacts. No compiler or GPU was
invoked to produce these static findings. The typed captured-input comparison below is complete. Normal-game
acceptance remains owned by the integrating agent.

## Actual delayed products

Run11 was `20261117T005410.997860Z-performance`, source
`9ad1b6361d8bbeb9053b462a090496b7df72986a`, compiler
`3e11663cc18f06fa7eec3abea78d7e0deefa54b30906cf325cfc2f7921d4df93`.
The authenticated 412-byte recipe `fcbfb4a0...` joined the publication at
game.err line 49256 and required DRAW_MESH job 1119683. Its three artifacts sum
exactly to 297659 words. This job never entered the Vulkan driver in Run11.

Run12 was `20261117T012255.522331Z-performance`, source
`731f8dc208fa1407098132602cad4ef07592b0ec`, with the same compiler.
Recipe `7c2bf1ef...` at line 62205 joined required job 1575656 and 312980 words.
The same task is paired with a different mesh and fragment source.

| Run | Task words | Mesh words | Fragment words | Fragment Phi nodes | Fragment flow |
| --- | ---: | ---: | ---: | ---: | --- |
| 11 | 37267 | 49463 | 210929 | 10604 | InstructionDispatch |
| 12 | 37267 | 54502 | 221211 | 11719 | InstructionDispatch |

Run11's fragment contributes 70.863% of the pipeline words. Its Phi
instructions alone occupy 81062 words. The seven image type groups and 170
samplers remain genuine ABI facts. This receipt does not attribute expansion
to image cardinality or claim a driver speedup from word counts.

## Complete entry and producer proof

Both actual fragments have exactly one unconditional BRX R32 and one
unconditional scalar-u32 C1 LDC producer. The only intervening instruction is
opcode 0x819 writing R33, which existing register-preservation analysis accepts.
Each exact immutable C1 slice supplies four valid target indices, including
zero. Each source has 20 direct target indices. None can enter after the
selected LDC and before or at its BRX.

| Source prefix | C1 byte range | LDC site | BRX site | NOINC site | Predicate | Target | Continuation |
| --- | --- | --- | --- | --- | ---: | --- | --- |
| 973d1942 | 28416..28672 | +0x4520 | +0x4540 | +0x5b80 | 1 | +0x5ba0 | +0x5b90 |
| 523d6ce3 | 28672..28928 | +0x45b0 | +0x45d0 | +0x5c10 | 0 | +0x5c30 | +0x5c20 |

Both NOINC encodings satisfy the exact narrow masks in PR 159. Both indirect
sets contain only opcode 0x949. Neither contains a RET. Source envelope hashes,
C1 hashes and the complete selected interval metadata are in receipt.json.
The native C1 binding names the immutable source slice at the declared offset.
It does not use a later mutable guest constant buffer for this certificate.

The old blanket opcode 0x944 rejection discarded this closed-entry fact.
The new guard admits only the verified bare relative NOINC mode. This transfer
pushes no return address. The existing decoder, blocks planner and dispatcher
retain its original predicate, direct target and false-predicate continuation.
Every actual indirect still needs the existing complete C1 proof. Unknown or
stack-pushing call modes, RET, a crossed control edge, a bypassed load, and
unproved register preservation keep the original instruction-dispatch fallback.
The executed C1 load, failed-load zero, checkpoint and missing-PC fault remain.

The read-only Eglantine reference at commit
`cf6cfe9caa6e160d3562742308a38eb3c9014789` independently documents NOINC's
no-return-push mode and the predicated-NOINC-plus-BRA transfer pattern.
Its paths and file hashes are recorded without copying reference source.

## Exact input comparison

Build the frozen producer through `cargo build --release -p host --bin prepare-shaders`.
No extra analyzer is necessary to read final typed artifact control flow.
The optional source analyzer target is `-p ampere-spirv --bin ampere-spirv`.

`compare.py` accepts absolute `--producer`, `--validator`, `--source-root`,
`--compiler`, and a fresh private `--out` directory. It uses the two exact
observed TKNGFX04 requests listed in receipt.json. It copies only their
authenticated immutable source closures into that output. The full ABI and
specialization bytes are unchanged inside ordinary TKNJOB01 records naming
the new compiler. The normal exact-record worker authenticates and consumes
those records. The graphics worker is unsuitable here because for_device
clears the runtime-image route before renderer qualification.

The helper permits two sequential jobs within one 60-second comparison, each
with a 30-second child limit and a 1 GiB shared compiler-tool address budget.
It reports the Rust-returned artifact key and fingerprint, checks serialized
interface and ProgramInfo equality apart from the one control-flow byte, and
runs spirv-val on the old and new modules using Vulkan 1.4 and the captured
dynamic-offset allowance. Original source and SPIR-V files stay in the private
output. Only result.json is suitable for a later evidence commit.

## Separate readiness finding

Run12's prior fragment request `6c519...` and observed request `05016...` resolve to
different canonical keys, `255dc246...` and `6955d48a...`. Their sampler counts are 171
and 170. Both 221211-word artifacts predate Run12. Runtime image counts already
normalize. This raw request difference therefore does not establish new CPU
compilation. The seven mixed image groups fall outside the bounded optional
two-group startup family. Exact PSO state and startup installation are tracked
by the driver owner separately.

The Python inspection authenticates envelopes and content fingerprints. It
does not replace ordinary Rust artifact ingestion or SPIR-V validation.
No original guest bytes, emitted SPIR-V, gameplay claim or forest-success claim
is included in this checkpoint.

## Typed comparison completed

The integrating owner built source `a00a3700f32512c358dca7fc0d767904cbf3833d`
and ran the reviewed helper with the genuine new compiler identity
`b9a48736df767781e1aae94a44317f3e125b7161dcbc8658d3029ff78432fcb7`.
`typed-comparison.json` is an exact copy of its 5623-byte result, SHA256
`6f3fe1a3e3113332af75b2736fe155a038d8278a836c70911aa375d608067dd9`.
The comparison finished in 2169.373 ms.

| Captured fragment | Old words | New words | Old Phi nodes | New Phi nodes | New flow |
| --- | ---: | ---: | ---: | ---: | --- |
| Run11, source973d | 210929 | 70214 | 10604 | 1095 | BlockDispatch |
| Run12, source523d | 221211 | 73663 | 11719 | 1169 | BlockDispatch |

Both old and new SPIR-V modules passed spirv-val. The ordinary Rust worker
validated each new exact request and artifact. The complete serialized
interface and ProgramInfo remained equal apart from the expected control-flow
classification byte. Source, ABI, optimizer policy, target facts and every
specialization byte remained fixed for each pair.

The owner used a 2 GiB systemd aggregate envelope. The reviewed helper imposes
a 1 GiB address-space limit and compiler-tool budget per sequential worker,
a 30-second child limit, and one 60-second combined comparison budget.
`comparison-provenance.json` records the helper, build, binary, validator and
result provenance. Private source copies and SPIR-V remain outside this commit.

The new compilation elapsed times were 717.075 ms and 817.186 ms. The old
baseline came from authenticated stored artifacts, so these are not a
before/after compiler timing ratio. This comparison establishes the intended
control-flow activation and smaller optimized representation. GPU driver cost,
visible rendering, forest progression and FPS remain game acceptance work.

## Normal Run13 activation and stop

The same frozen source and compiler ran normally in
`20261117T014922.807625Z-performance`. Startup rebuilt its old-identity CPU
inventory, completed at 175.3486 seconds, and first presented a guest image at
184.739 seconds. The integrating owner visually verified title and Options.
The observed Options HUD was 40.9 FPS, so this run does not meet the 60 FPS goal.

| Exact retained recipe | Driver job | Old words | Current words | Driver return |
| --- | ---: | ---: | ---: | --- |
| Run11 `fcbfb4a0...` | 1339 | 297659 | 156944 | Success, 5371 ms |
| Run12 `7c2bf1ef...` | 688 | 312980 | 165432 | Success, 2472 ms |
| Legacy `196fba70...` | 217 | 312980 | 165432 | Success, 1644 ms |

The logged recipe identities join these jobs directly. Their current word
counts exactly equal the unchanged task/mesh contributions plus the smaller
validated fragments. These are driver-return observations, not inferred
program-index joins or a before/after timing ratio.

Forest loading later waited on a different required graphics request,
job 1800385 with 159093 words. It remained outside the driver through the last
145319 ms admission-wait record. The owner sent SIGINT at monotonic
142704209629566 after progress stopped. The runner exited zero. The final
worker failure line followed that owned interruption and does not show an
entered Vulkan compile failure. The forest and gameplay remain unverified.

`run13-runtime.json` contains the complete final log hash, exact selected
startup rows, bounded final-wait rows, stop record, verifier metadata and the
integrating owner's scene observations. This is a measured shader-shape
improvement with normal startup activation, not a forest-success claim.
