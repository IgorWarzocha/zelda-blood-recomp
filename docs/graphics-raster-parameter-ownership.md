# Graphics raster parameter ownership

Guest graphics executables share core Vulkan dynamic raster parameters.
Each admitted Draw owns the current parameter words. The native pipeline keeps
its exact shaders, descriptor schema, formats, sample and shading-rate state,
enables and stencil write masks.

## Static executable state and current parameters

The [Vulkan dynamic-state definition](https://docs.vulkan.org/refpages/latest/refpages/source/VkDynamicState.html)
allows these core scalar values to be supplied by recording commands. Their
corresponding creation-time values are ignored when the declaration is dynamic.
The [state lifetime rules](https://docs.vulkan.org/guide/latest/dynamic_state.html)
still require valid current command-buffer state before the draw.

| State | Executable owner | Draw owner |
| --- | --- | --- |
| Depth bias | Enable and primitive-dependent bias selection | Constant, clamp and slope bits |
| Blending | Enable, equations, factors and colour write masks | Four blend-constant words |
| Lines | Polygon and raster state | Line-width bits |
| Stencil | Test, compare and operation selection, exact front/back write masks | Exact front/back compare masks and references |
| Depth bounds | Enable and depth format | Minimum and maximum bits |

`host/.../render/pipelines.rs` excludes the current parameters from its
`Fixed` key. `raster::values` captures the original GraphicsRead values for each
Draw. `nvn::RasterValues` stores float operands as words, preserving signed zero
and NaN payloads in equality and later command emission.

`RasterDeclaration` is retained with the native pipeline. Its enables come from
the original effective recipe, including mesh output primitive selection. It
checks current feature-dependent operands before recording. Inactive bias and
bounds values do not become new faults. Enabled bounds retain Vulkan's range
requirements. Core dynamic parameters do not require a new extension bundle.

Stencil write masks stay static because `Output` derives attachment write roles
from them. The existing image effects, STORE/NONE selection and scene companion
qualification retain their original proof. Changing executable reuse grants no
material, mapping, byte or completion authority.

## Native command paths

| Consumer | Parameter establishment and reuse boundary |
| --- | --- |
| Ordinary draw | `Launch::encode` applies changed parameters after the pipeline bind and before the draw. A prior value is borrowed only from the same pipeline inside the current uninterrupted rendering instance. |
| Generated draw region | `begin_generated` establishes the complete parameter declaration. Adjacent region membership compares exact parameter words. |
| Retained whole tape | Every recorded generated action establishes its own parameters. `GeneratedIdentity` carries the exact words, so tape reuse rejects changed values even when the executable is shared. |
| New or resumed physical command buffer | Rendering starts without a native-state witness. Region entry ends the old instance, and region completion invalidates its state before the following physical segment. |
| Helper, dependency or rendering cut | Existing `Rendering::end` and generated-execution invalidation revoke the prior witness. The next consumer establishes current values again. |

The original LaunchPlan nominates an existing generated identity only after
`GeneratedIdentity::matches` checks the current launch. Pointer equality cannot
lend an earlier invocation's parameter state. Conditional rendering keeps the
same current state commands and original action gate.

Persisted recipe records keep the complete first observed request, including its
original dynamic values. Changing only those values does not invalidate the executable.
Old records remain checksum-validated input and deduplicate under the new key.
Vulkan's dynamic declarations participate in actual native pipeline creation,
so an old baked driver product cannot substitute for the new executable. Shader
emission, specialization and artifact namespace rules are unchanged by this
owner migration. Window diagnostics take blend constants from the current Draw.
