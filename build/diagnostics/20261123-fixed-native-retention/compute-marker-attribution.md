# Native compute attribution through retained programmes

The current whole-tape/DGC implementation does not provide a path that relabels an executed guest compute shader under another API PSO merely because the primary command buffer is reused. Guest compute is excluded from whole tapes. Its ordinary native path explicitly binds the exact installed compute executable before every direct or indirect dispatch. Mesa records that bind's pipeline hash into the GPU command stream, so primary replay repeats the same marker.

This source result rules out the proposed retention mechanism. It does not prove that Source a982 executes in a particular captured host-present interval, or exclude an unrelated profiler or shader mapping defect.

## NVN route

| Owner | Source fact | Attribution consequence |
| --- | --- | --- |
| `Launch::generated_qualification` | Calls `self.draw().ok_or("unsupported_args")` before constructing a generated shape | A native `Action::Dispatch` or `Action::Indirect` cannot qualify |
| `tapes::plan::Input::new` | Declines the tape when any Launch lacks a generated shape | A mixed programme containing native guest compute takes the ordinary command route |
| Generated token layout | Has only Direct, Indexed and Mesh draw kinds | It emits no guest-compute dispatch token or graphics pipeline-switch token |
| `program::encode::record_op` | Ends rendering for a non-draw Launch and passes no continued prior draw | A previous graphics draw cannot suppress compute binding |
| `Launch::encode` | Any possible prior is filtered through `Launch::draw`; binds the exact executable and then calls `cmd_dispatch` or `cmd_dispatch_indirect` | Every guest compute Launch records its own `COMPUTE` pipeline bind |

NVN source references are [generated qualification](../../../nvn/src/execute/generated.rs), [tape admission](../../../nvn/src/program/tapes/plan.rs), [token layout](../../../nvn/src/generated/layout.rs), [ordinary operation encoding](../../../nvn/src/program/encode.rs) and [Launch encoding](../../../nvn/src/execute.rs).

The whole-tape command may contain NVN utility compute dispatches for timestamps, samples or predicate outputs. Those are the utility engines' recorded commands. They are not a generated execution of the missing guest native compute shader.

## Exact Mesa 26.2.5 marker path

Source root on the desktop:

`/home/igorw/.cache/zelda-tools/mesa-26.2.5-selected/mesa-26.2.5`

The inspected files come from the corresponding local `mesa-26.2.5.tar.xz` archive. No driver build or device workload was performed.

1. `src/amd/vulkan/radv_device.c::radv_device_init_rgp` initializes SQTT when device RGP trace mode is enabled. `init_dispatch_tables` installs `sqtt_device_entrypoints` in that mode. The BO and wrappers exist before the later capture trigger. A primary recorded before that trigger is not missing markers for that reason.
2. `layers/radv_sqtt_layer.c::sqtt_CmdBindPipeline` calls the normal driver bind and then `radv_describe_pipeline_bind`. The marker stores the command buffer ID, the actual bind point and both halves of `pipeline->pipeline_hash`.
3. `tools/radv_sqtt.c::radv_emit_sqtt_userdata` and its `_cs` helper emit the marker dwords as GPU command packets in the command stream. Reusing the primary replays those packets. The submission does not substitute a fresh unrelated PSO value.
4. `sqtt_CmdDispatch` wraps `DispatchBase` with the Dispatch event type. `sqtt_CmdDispatchIndirect` wraps the indirect call. `radv_cmd_buffer.c::radv_compute_dispatch` consumes the currently bound compute pipeline and compute shader, emits the native pipeline as needed, and emits the dispatch event/packets.
5. `layers/radv_sqtt_layer.c::radv_register_pipeline` registers a PSO correlation from `pipeline->pipeline_hash` to the same hash, and registers the code object loader event against that hash. There is no whole-tape-specific compute hash translation here.

## Internal DGC compute is a different attribution boundary

`radv_CmdExecuteGeneratedCommandsEXT` performs implicit preparation through `radv_prepare_dgc`. That function enters a meta operation, binds the layout's internal compute pipeline, emits `radv_CmdDispatchBase`, then ends the meta operation.

`meta/radv_meta.h::radv_meta_bind_compute_pipeline` saves the previous compute pipeline before calling the direct driver bind. `meta/radv_meta.c::radv_meta_end` restores that saved compute pipeline. These internal calls bypass the application's SQTT pipeline-bind wrapper. The ExecuteGeneratedCommands wrapper is represented as an ExecuteCommands API marker because this RGP format lacks a dedicated ExecuteIndirect Vulkan event.

That source behavior is a caveat for attributing internal preprocessing waves. It is not a mechanism for an ordinary guest compute dispatch to omit or inherit its application pipeline marker. NVN records its explicit compute bind again immediately before that dispatch. The current generated layouts also contain no compute execution-set token.

Mesa has another deliberate hardware-CS attribution case: `radv_describe_pipeline_bind` emits a `COMPUTE` bind marker on the gang command stream when a graphics pipeline contains a task shader. It retains the graphics pipeline's PSO hash. Hardware CS activity under a graphics PSO can therefore be task-shader work. It must not be assumed to be the missing native compute shader or DGC preprocessing without matching its actual code object.

## Decision boundary

The missing Source a982 PSO cannot be explained by the new native tape accepting that guest compute launch through DGC, by compute bind elision, or by replay replacing the recorded PSO marker. The existing captured executed-PSO list and actual shader code remain the evidence for whether that shader ran in the selected hardware interval. Preparation of a shader or its presence in the RGP code-object database does not supply that execution evidence.
