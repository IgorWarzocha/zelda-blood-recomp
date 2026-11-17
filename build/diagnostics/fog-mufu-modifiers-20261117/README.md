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
