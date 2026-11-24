# Graphics raster parameter ownership

Guest graphics executables now share core Vulkan dynamic raster parameters.
Each admitted Draw owns the current parameter words. The native pipeline keeps
its exact shaders, descriptor schema, formats, sample and shading-rate state,
enables and stencil write masks.

## Why this owner changed

The retained original graphics requests expose changing depth-bias values as a
large source of native pipeline permutations. Two completed cold Forest gates
prepared exactly the same number of distinct host executable keys:

| Capture | Retained recipes | Created PSOs | Duplicate recipes | Incompatible recipes | Graphics preparation |
| --- | ---: | ---: | ---: | ---: | ---: |
| `20261124T011011.166517Z-performance` | 39,966 | 6,821 | 32,196 | 949 | 376,260 ms |
| `20261124T041052.942048Z-performance` | 40,550 | 6,821 | 32,780 | 949 | 525,338 ms |

These are complete batch measurements from each capture's `game.err`. The
compiler identities differ. They do not establish a per-change timing effect.
The additional 584 recipes all reach duplicate classification. Inventory growth
did not add a distinct prepared PSO in these two runs.

A bounded census follows the 6,821 `nvn.graphics_startup_pso` records from the
second capture. Every recipe checksum is verified before decoding. Those records
reference 3,735 exact stage requests and 853 original source identities. The
larger historical request directory is not scanned for this census.

| Exact retained-record grouping | Groups |
| --- | ---: |
| Complete original records | 6,821 |
| Omit depth-bias parameter words only | 3,425 |
| Omit the migrated parameter words and retain both stencil write masks | 3,425 |

The grouping retains exact raw stage-request tuples, original fetch declarations
and legacy tail fields. It also retains every enable, both write masks, formats,
shader-rate values and sample state. There are 48 distinct depth-bias triples and
two distinct stencil write-mask pairs. The 3,425 groups are a conservative bound
on candidate executable keys for those records. They are not a measured driver
creation count or startup duration. No shader equivalence is inferred from
matching source names.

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

`host/.../render/pipelines.rs` removes only the current parameters from its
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
original dynamic values. New values no longer create a new executable cache miss.
Old records remain checksum-validated input and deduplicate under the new key.
Vulkan's dynamic declarations participate in actual native pipeline creation,
so an old baked driver product cannot substitute for the new executable. Shader
emission, specialization and artifact namespace rules are unchanged by this
owner migration. Window diagnostics take blend constants from the current Draw.

## Validation and remaining work

Source review covers ordinary recording, generated regions, whole tapes,
logical chunks, physical segment transitions and existing invalidation cuts.
Rust 1.100.0 formatting and `git diff --check` pass. The frozen functional source
`00f7eb36db4dbf4516c336c558582db69ffe40be` passed an isolated release host check
with actual Cargo and rustc 1.100.0, a private target and 12 jobs. Cargo reported
successful completion in 14.01 seconds. The JSON artifacts identify the exact
worktree host, nvn and vk manifests with `fresh=false`; all 8,514 tracked source
hashes remained unchanged.

The preserved first and exit resource samples show `cpu.max = 120000 10000` on
both the owned slice and shared envelope. Memory peaked at 1,963,442,176 bytes,
with no high, max or OOM events. The exact owned slice retired empty. The receipt
writer failed after Cargo completed because it read the CPU controller from the
launcher scope instead of the enclosing slice. The recovered receipt records
that wrapper failure and preserves Cargo's `build-finished: success=true`, the
original artifact manifest and resource samples. Cargo was not rerun and no
unpersisted process return code is claimed. Local evidence is retained under
`build/pipeline-startup-20261124/check-00f7eb36/`.

The assembled original Forest gate passed at `6b044aacc5ae5a36bd01e9e82dd365fa7b6b50ec`.
The actual warm inventory created 1,937 PSOs with zero preparation errors, and
two original Forest captures bracketed the CPU window. See the
[combined qualification](raster-window-guard-qualification-20261124.md) for exact
products, coverage and limitations. Changed inventories and retained warm caches
prevent a controlled preparation-time comparison. No cache was cleared.

The historical startup drain remains synchronous. This change reduces duplicate
executable work inside that path, but it does not remove the full-history boot
barrier, stage-request reconstruction or all native pipeline permutations.
Known useful preparation, stage-library reuse and the broader checklist goals
remain open. Judge the compiled candidate using actual startup products and the
same real Forest route, with current operands and output preserved.
