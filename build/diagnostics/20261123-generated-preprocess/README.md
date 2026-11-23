# Retained whole-tape generated preprocessing

## Reached work and selected driver

The warm Rust 1.100 candidate 20261123T055557.919588Z-performance reported
134,617 prepared generated regions and 125,315 newly recorded regions across
the whole run. These are lifecycle totals, including startup, not timed-window
rates. The whole-tape recorder creates one generated Run per original draw.

Before this change Run::record always passed false to
vkCmdExecuteGeneratedCommandsEXT. Mesa 26.2.5 radv_prepare_dgc dispatches its
internal compute shader with ceil(maxSequenceCount / 64) groups. The implicit
execute path then adds CS_PARTIAL_FLUSH, INV_VCACHE and INV_L2 before execution.
Repeating that path between individual draws is concrete representation work;
RGP's uncovered barrier percentage does not separately identify those internal
transitions. The RGP metadata wrappers do not positively register this internal
pipeline, so an unnamed compute event is not proof that it is preprocessing.

Selected official release source hashes:

- `radv_dgc.c`: `a9c00f846f2d44ec27687a7db5f6d9060c1adeac0ab527fe623c11ca595ace06`

- `radv_cmd_buffer.c`: `e87a50baf5412525a205714cb83c6bfbae96359048ea816f27cc26f8c860d542`

## Replacement and original ownership proof

Nonpredicated whole-tape draws use an explicit-preprocess layout. The execution
primary still records every original draw, predicate, report, timestamp, query,
transfer and barrier at its original point. While that primary is being recorded,
the companion snapshots each eligible draw's exact graphics state. Both are
primary command buffers from the original tape's pool; neither uses simultaneous
execution. All preprocessing commands go into the companion, outside rendering,
followed by one COMMAND_PREPROCESS_WRITE to DRAW_INDIRECT/INDIRECT_COMMAND_READ
memory dependency. The existing physical submission contains companion then
execution, with no extra queue submission or host completion wait.

The preprocessing inputs are the Run's exclusive private stream/count storage.
The action tokens are direct, indexed or mesh draws with host-published argument
records; no COUNT action follows another guest buffer. Shader data referenced by
root, vertex or index addresses remains current invocation data and is not read
to prepare these tokens. All current Sources, resource selections, mapping
admissions and completion owners remain on the original programme.

A conditional draw retains implicit preprocessing at its original ordered cut.
Vulkan requires the conditional state and predicate value to match preprocessing
and execution; moving an unknown guest-produced predicate earlier is not valid.

The original retired tape records whether preprocessing actually completed.
Only Program::retire_physical, after the accepted receipt, can establish this
fact. An unsubmitted cache return cannot. Exact changed-record comparison already
owned by Run::update revokes it when any explicit stream or count changes.
If all explicit inputs are unchanged, the same execution primary uses the same
preprocess output and the companion is omitted. If any changed, all explicit
draws in that tape are preprocessed together. Current report/predicate table
updates do not masquerade as DGC input changes.

Explicit and implicit layouts have separate keys and returned-slot pools under
the existing shared caps. An incompatible previous native command dies before
its scratch range is recorded again. The original tape pool dies before its Runs;
the same physical lease protects both primaries. The additional primary is
charged to retained ownership without changing budgets.

## Validation contract

Rust 1.100 is required. Source formatting and diff checks precede one assembled
real forest run with the recorder and buffer ownership changes. No synthetic
workload or new cache-size option is introduced. Frame-rate improvement is not
established by this implementation receipt.

The existing accepted-batch diagnostic adds actual submitted preprocessing
primary count, its draw count and draws reusing completed preprocessing. These
execution counts include repeated uses of the same Programme; construction and
retention counters keep their previous meanings. They are off in the ordinary
no-causal acceptance run.

## Primary references

- [Vulkan extension purpose and preprocess reuse](https://docs.vulkan.org/refpages/latest/refpages/source/VK_EXT_device_generated_commands.html)
- [Preprocess state snapshot and outside-rendering requirements](https://docs.vulkan.org/refpages/latest/refpages/source/vkCmdPreprocessGeneratedCommandsEXT.html)
- [Execution validity, unchanged input and predicate requirements](https://docs.vulkan.org/refpages/latest/refpages/source/vkCmdExecuteGeneratedCommandsEXT.html)
- [Mesa 26.2.5 DGC implementation](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/vulkan/radv_dgc.c)
- [Mesa 26.2.5 generated execution](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/vulkan/radv_cmd_buffer.c)
