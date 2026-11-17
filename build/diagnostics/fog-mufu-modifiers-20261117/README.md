# Fog MUFU source modifiers

Source correction: `3aef71dc6ffe9a0ff9db690fa43fd34c30964089`.
Base: `fe89a21825be85fe1fff5095f441f8a33c40f47e`.

## Defect and correction

The MUFU decoder extracted only the value from a floating operand, then constructed a new operand with both modifiers cleared. The existing emitter already applies absolute value, then negation, then the special function. Retaining the shared decoded operand repairs the lost semantics without changing arithmetic exception handling.

The exact fog fragment contains 67 MUFU instructions: 54 register and 13 constant-bank forms. Thirteen register instructions carry absolute value and four carry negation. Examples include LG2 at +0x4f0, negated RCP at +0x540, and negated EX2 at +0x14b0/+0x14c0/+0x14d0. A logarithm of a negative input can produce NaN when its requested absolute-value modifier is lost; the individual runtime operands and complete later pixel contribution are separate proof obligations.

The fix uses the existing floating source decoder for all four already accepted opcodes. Register, constant-bank and uniform-register selections remain unchanged. Immediate MUFU keeps all literal bits and does not reinterpret its sign/exponent bits as modifiers. Selector checks, instruction guards, destinations, CB validation and the special-function implementation are unchanged.

## Captured workload and limits

Run24b recorded the first selected fog operation after Load. Its metadata reports physical and fault validation. Root and the shader owner decoded a finite, varied HDR target before that operation and an after plane whose every word is 0xfc3f07e0 (all RGB NaN). The exact plane, metadata, producer and compiled module hashes are in receipt.json. This receipt does not claim that missing modifiers alone explain every observed NaN or that this invocation produced the later visible frame. Three sampled volume inputs were omitted by the existing capture. Frame-dump configuration disables persistent exact-owner image sharing from startup, so this is not normal-mode performance or alias acceptance.

actual-sites.jsonl contains ordered decoded operation/site/register/modifier metadata only. Original shader binaries, physical uniform data, input images and compiled modules remain private.

## Source and reference boundaries

Lichii, Hookshot and Longshot's local Ampere lowering routes the actual register/CB MUFU forms through operand(1). Their operand/materialize helpers decode bits 62/63 and apply the modifiers before the special function. Exact reference revisions and file hashes are in receipt.json. These related implementations are reference source evidence, not independent console measurements. Their uniform-specific shortcut is not cited as independent confirmation for the UR form.

The shared Inst list feeds direct compile, DecodedSource::compile and the translate/translate_vertex wrappers. MUFU remains unsupported by the conservative scalar-provenance evaluator. Both edited Rust files participate in shader/native_identity.rs's compiler emission hash, so the normal compiler identity changes and old artifacts are not treated as current. No ABI layout or cache policy is changed.

## Validation

Scoped rustfmt and git diff --check passed. The touched Rust files contain 386 and 238 lines. No build, compiler invocation, synthetic test, game run or profiling was performed by this owner. Root owns the combined build and the actual fog/forest acceptance.

## Build25 / Run25 actual checkpoint

The root-owned Build25 passed in 165.731889 seconds from integration
`d23deb709a56d2e14ca67d28081d7e497b9088cb`, producing compiler
`f5845364c17275cb4d379e8459870fed2b6d0168c2c9436450d24357c4550a24`.
The independent immutable-artifact receipt at commit
`b4350d6ed671c8b7a0b3736a5a06e76a8b012fe7`,
`build/diagnostics/run25-fog-production-20261117/production.json`,
authenticates the exact current requests and five restored modifier sites. This
checkpoint references that receipt and its SHA256; it does not repeat disassembly.

Run25 prepared all 3,808 observed graphics requests. The exact retained fog recipe
`006a0245…889e` queued pipeline 122 with 26,625 SPIR-V words, and its native job
returned successfully. The 16,632 ms reported job elapsed time includes admission
waiting and is not an isolated driver-call duration. The retained pass completed
with 903 owner installations and zero unavailable current products, then startup
finished with 1,176 retained native pipelines.

The actual scene remained heavily washed out, with faint geometry and forest HUD.
Root observed `window-874.png`, SHA256
`15e24f4e4ec192152193f562d36ab2801bbeb88aacb66835a4b8666fdba7d34e`,
and recorded an owned SIGTERM after the visual observation. The runner reported
`process-error/-6`; this was not a clean exit, and there was no automatic
visual-failure flag. Root's stop receipt preserves the unusable scene independently
of that runner classification. No forest fix or performance improvement is claimed.

`run25-observation.json` joins the build/run identities, immutable artifact receipt,
native job and owner-pass evidence, final stable log hash, root scene observation,
and termination boundary. `run25-selected-log.jsonl` contains only eight bounded
metadata rows. The run used a bounded replay phase window, so it is not normal
performance acceptance. It did not capture the corrected fog operation's pixels or
the missing volume inputs.
