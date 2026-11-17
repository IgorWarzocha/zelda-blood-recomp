# Runtime sampled-image publication

Prepared against desktop main `1d0ebd200a41590b86cf59cdc76195513a5d9a72`. The source series is frozen at cloud `aa233ec9d0a95370e3652347e7e49d57bcb7512b`; original cloud validation-only checkpoint is `608d01993bd1e0b3dd6dfe7f13a960102bd5e72f`. Cloud snapshot ancestry must not be pushed to the canonical repository. Apply the listed individual patches to canonical-based branches.

## Four-PR draft stack

| Order | Suggested title | Body file | Cloud patch commit | Suggested branch/base |
|---|---|---|---|---|
| 1 | ampere-spirv: make sampled image bounds runtime data | `01-ampere.md` | `cc2c9483e1a2d86c1657cf523aa3bc299f4945d7` | `perf/runtime-image-directory-20261116` from main |
| 2 | shader: share sampled array artifacts across live occupancies | `02-shader.md` | `7b76d4edc1749efd470c6487ec5b3ec6dfd51422` | `perf/runtime-image-artifacts-20261116` from 1 |
| 3 | vk: validate runtime sampled arrays on the native heap | `03-vk.md` | `286ee64c412293966bb4ce997c43ee875e3b3111` | `perf/runtime-image-vk-20261116` from 2 |
| 4 | nvn: reuse graphics products as sampled directories grow | `04-nvn.md` | `aa233ec9d0a95370e3652347e7e49d57bcb7512b` | `perf/runtime-image-nvn-20261116` from 3 |

Patch files are under `/workspace/scratch/50e55c0e522f/`: `runtime-image-cardinality-ampere.patch`, `runtime-image-cardinality-shader.patch`, `runtime-image-cardinality-vk.patch`, `runtime-image-cardinality-nvn.patch`, and `runtime-image-cardinality-validation.patch`.

The semantic dependency is ampere-spirv → shader, plus independent VK support, then NVN activation. The linear publication stack makes each crate diff reviewable. Ampere alone adds fields consumed by shader's manual codec, so it is not a complete-workspace build checkpoint. Build/accept the integrated first four patches. The final NVN PR also includes the reproducible validation command and these publication notes. File 05-validation.md describes that evidence; no fifth PR is needed.

## Main overlap that must be preserved

A read-only comparison from original desktop source `948f7c441a01a322bba6686ba1e294e156daf494` to current main found two overlaps among the 34 changed runtime files:

- `nvn/src/native/replay/native_shader/product.rs`: preserve PR120's `pending_request` argument threading and exact request-key capture before returning `NativeCompilationPending`.
- `nvn/src/native/replay/graphics/native/retained/rebuild.rs`: preserve `mut record` and its `interface_pending` reconstruction of vertex layout, shading rate and mesh primitive.

Apply scoped hunks to these files. Replacing either file with the frozen cloud version would remove main's merged work. Root's build5 integration also adds phase labels in `native_shader/images/resources.rs`; preserve those labels when changing its declaration signature/count selection.

## Interfaces to inspect before build6

### 1. Three count representations

The exact live `ImageBinding.count` belongs to the NVN plan and persisted request. `RUNTIME_SAMPLED_COUNT = u32::MAX` belongs only to the compiler's canonical runtime array. `DescriptorBinding.count = 0` belongs only to an enabled native-heap sampled declaration. Neither sentinel may become an allocation size or an unchecked descriptor loop bound.

Trace `ampere-spirv/src/interface/images/runtime.rs` → `shader/src/native/artifact_store.rs` → `nvn/.../images/resources.rs` → `vk/.../graphics/descriptors/runtime.rs`. VK must resolve actual bounded counts before the existing complete-array validators and heap materialization. Pipeline declaration/cache identity must retain the zero-count marker.

### 2. Directory producer and generated consumer

NVN `images/directory_map.rs` writes one 16-byte header per image/sampler binding, sorted by binding. Each header is `binding, first, end, total`; indices count records, and total includes headers plus map entries. `images/maps.rs` publishes the headers and entries in one immutable snapshot and returns that same total in the root.

Ampere `emit/native/images/lookup.rs` and `runtime.rs` must use the same ordering and root convention. Before header loads, the root must name a nonzero directory large enough for all headers. Before binary search, binding, total, extent and count must agree. Returned image indices must be smaller than the actual group count. Mixed static groups and samplers still require exact counts. A missing handle must reach the existing executed-access fault path.

### 3. Request persistence, product reuse and PR120

`Specialization::same_executable` may ignore only eligible sampled counts when both explicit runtime modes are enabled. It must continue comparing source/type/instruction/IO/sampler and other device facts. A shared product's representative specialization can have an earlier occupancy; its live `StageProduct.image_plan` must remain the current validated plan.

The representative request must exist before retained whole-draw keys reference it. Main's exact pending-request key must still correspond to the actual record persisted before compilation. Inspect both overlapping files and `native_shader/metadata.rs` together. Product reuse does not prove physical views, mapping generations or fault tickets.

### 4. Codec and compiler identity transition

The added `Specialization` and `RequiredFeatures` fields alter manual codec payloads. Graphics schema 4 retains actual occupancy; schemas 1–3 decode with the new mode disabled. `for_device` clears a retained mode before the current NVN route selects it.

The compiler emission identity changes automatically; old cold/artifact records stay outside the new identity. This also creates cold CPU work for native artifacts whose individual source semantics did not change. Do not infer a warm startup cost from build6's first new-identity launch. ABI_VERSION remains 1 because root layout is unchanged and the alternate directory contract is explicitly keyed; inspect this compatibility boundary together with all codec consumers.

### 5. Device route agreement

VK's capability comes from the feature actually enabled on the logical device. Selection also requires the current native graphics heap route, null-descriptor support and sufficient heap push data. NVN enables runtime arrays only for vertex/fragment paths, with actual sampled totals within device limits and each dynamic group within the guest texture20 bound.

Startup, headless preparation, live plans and retained rebuild must call the same selection policy. Compute, unsupported stages and descriptor-set fallback retain exact arrays. The full array and per-stage/set counts remain live VK validation responsibilities.

### 6. What CPU validation cannot establish

The prepared captured-input command checks normal keys, typed ingestion, independent complete-artifact equality and SPIR-V validity. It does not exercise Vulkan heap binding maps, directory memory reads, physical resource lifetime, rendered pixels or forest progression. Root still needs the coordinated build6 and ordinary renderer run before any correctness or performance claim.

## Evidence whitelist

Publish this script and metadata, `result.json`, and selected `*.out`/`*.err` text logs from its fresh output directory. The JSON contains identities, hashes and specialization metadata, not original guest instruction bytes.

Do not stage the output directory recursively. Exclude `shared/`, `independent/`, `originals/`, `native-direct/`, binary `*.request` files, `*.spv-cache`, and emitted `*.spv`. Those are private compiler working inputs/outputs. No such binaries are included in the publication or validation patches.

## Published upstream checkpoints

- ampere: 2d7c6b5731998e979a1afd45141b1fe396c3744a; https://github.com/IgorWarzocha/zelda-rust-recomp/pull/133; branch perf/runtime-image-directory-20261116; both github and origin verified.
- shader: 8e56f38bb36535f5bdd5faae310a41e7a64bc945; https://github.com/IgorWarzocha/zelda-rust-recomp/pull/134; branch perf/runtime-image-artifacts-20261116; both github and origin verified.
- vk: 40747ea068aff79551e92e59d9f0c1b2016a68f7; https://github.com/IgorWarzocha/zelda-rust-recomp/pull/135; branch perf/runtime-image-vk-20261116; both github and origin verified.
