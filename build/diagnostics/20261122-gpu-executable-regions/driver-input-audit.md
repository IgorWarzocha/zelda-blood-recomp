# Driver inputs and retained physical stage publications

Source audit, 2026-11-22. Read against base `85be0e5791014143d4d144e459d9b18bb6090179` plus the generated draw input changes through `4463d444`. This records remaining work, not an implemented shader change or a performance estimate.

## What the current path actually does

| Value | Current source owner and physical path |
| --- | --- |
| Direct/indexed first instance | `host/src/graphics/guest_commands/render/stages.rs::inputs` and `render/template/stages.rs` put `first_instance` in driver word 0. `guest_shaders/banks.rs::Bindings::driver` and `banks/program.rs::driver` map that word to graphics C0 byte `0x644`. Vulkan draw arguments and generated records already carry the same value. |
| Indirect first instance | `guest_shaders/banks.rs::Launch::driver_patch` requires C0 `0x644..0x648`. `guest_shaders/resident.rs::PacketInputs::materialize` allocates writable private C0 for a stage using that bank. `render/arguments.rs::patch_indirect` copies argument byte 12, or byte 16 for indexed draws, into each such stage before its draw. |
| Guest instance ID | `ampere-spirv/src/emit/declarations.rs` declares `InstanceIndex` and `BaseInstance`; `emit/attributes.rs::read_attr` already subtracts the latter. This preserves the guest zero-based instance ID while Vulkan fetch uses `firstInstance`. |
| Vertex/base vertex | `render/arguments.rs::physical_args` passes `first` or signed `vertex_offset` to Vulkan; `emit/attributes.rs` reads `VertexIndex` directly. The current host does not separately write C0 `0x640` or declare `BaseVertex`. This describes current implementation, not proof of every guest C0 convention. |
| Draw ID | Driver word 1, mapped to C0 `0x648`, remains zero in current draw capture. There is no `DrawIndex` lowering. A generated sequence ordinal is not a guest draw ID. |

Direct C0 is not a separate 4 KiB upload call. It is embedded into the private root publication. `banks/program.rs::driver` still assigns it length `0x1000`; sparse capture reduces temporary CPU writes, but `resident/root_data.rs::Roots::write` materializes that full bank in the zeroed publication whenever it is required. Removing one field does not remove the bank while other source accesses still require it.

## What Vulkan supplies, and its limits

[BaseInstance](https://docs.vulkan.org/refpages/latest/refpages/source/BaseInstance.html) supplies the exact direct or indirect `firstInstance`, but only in the vertex execution model. [InstanceIndex](https://docs.vulkan.org/refpages/latest/refpages/source/InstanceIndex.html) includes that base, so the existing guest-ID subtraction must remain. Proven vertex-stage C0 `0x644` loads can therefore use the same hardware value; fragment, task and mesh consumers cannot use this builtin directly.

[VertexIndex](https://docs.vulkan.org/refpages/latest/refpages/source/VertexIndex.html) already includes `firstVertex` for nonindexed draws, or the index value plus `vertexOffset` for indexed draws. [BaseVertex](https://docs.vulkan.org/refpages/latest/refpages/source/BaseVertex.html) is also vertex-only and has different nonindexed semantics from an assumed zero-valued driver word. No additional replacement is justified merely by naming an offset “base vertex.”

The [EXT generated command sequence definition](https://docs.vulkan.org/spec/latest/chapters/device_generated_commands/generatedcommands.html) maps the current single-draw tokens to ordinary direct draws. Consequently [DrawIndex](https://docs.vulkan.org/refpages/latest/refpages/source/DrawIndex.html) stays zero for each current sequence. Sequence-index tokens explicitly supply a different value. Future count tokens perform multiple draws within one sequence and must preserve that distinction. With task and mesh stages, only the first active stage has a defined DrawIndex.

## What a shader-only change would leave behind

`ampere-spirv/src/interface.rs::ConstantUse` retains a bank number, maximum required extent and indexed-access flag, not exact driver-field requirements. `guest_shaders/banks/program.rs::Program` constructs physical bank layouts from those source facts. Replacing a shader load while leaving these facts unchanged would retain C0 construction, root capacity, publication and indirect patch copies.

More substantially, `guest_shaders/stages/template/invocation.rs::StageInvocation::packet` calls `PacketInputs::materialize` on every invocation. `template/invocation/packets.rs::State::stream_invocations` schedules that work for each admitted stage. The legacy `resident.rs::Recipe::packet` has a retained complete `StagePacket` and mapping/vacancy checks; the sealed/indexed invocation path does not lend that retained physical product. Logical plan reuse therefore still publishes fresh physical roots.

## Required replacement

1. Classify exact driver-field uses in source-owned analysis. Lower proven vertex C0 first-instance loads to BaseInstance, preserving the original control-flow position and guest InstanceId arithmetic. Unknown indexed accesses, partial/vector accesses spanning other fields, other stages and other driver layouts retain their original semantics until separately supported.
2. Separate logical queued values from physical GPU inputs. C0 values may still participate in CPU descriptor selection or guest-pointer admission. Keep those logical facts while removing physical C0 storage and patch copies only when the emitted shader no longer requires them.
3. Give an original stage site ownership of an immutable physical publication: executable, admitted buffer/view/material owners, root bytes and exact mapping/descriptor/pointer receipts. Reuse it when original mutation receipts remain current. On changes, replace only affected publications; do not re-walk every descendant to rediscover equality.
4. Keep draw arguments and genuinely varying fields in compact invocation records. GPU slots remain leased through physical completion. A new mapping incarnation, descriptor publication, vacancy change or real alias dependency invalidates the affected receipt; it must never silently reuse stale permission or data.

Acceptance should count actual stage materializations, root publication bytes, retained publication lends, and indirect C0 patch copies, alongside generated command/template reuse. Existing `copy_operand` totals combine indirect patches with CPU upload seed programmes (`guest_memory/coherency/seed.rs`), so they cannot establish patch-copy savings without distinguishing those owners. No FPS recovery is inferred from this source audit.
