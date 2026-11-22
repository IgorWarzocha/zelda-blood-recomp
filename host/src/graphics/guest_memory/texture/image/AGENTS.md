# Architecture priorities

- Keep texture geometry, successful view metadata and physical surface creation with the original texture incarnation. Reuse those owned products across catalogues, stage invocations and native plans; changing a wrapper or consumer does not create a new image identity.
- Separate immutable image preparation from mutable byte authority. A captured CPU seed owns its original acquisition cut. Admit that seed under the image-state lock without borrowing Device or reading guest bytes again. Existing surfaces and eager initial data keep their original selection.
- Pass the exact admission receipt to detached packet jobs. They may create views after ordered admission has established a retained seed, eager initial data, an installed surface or GPU-only storage. The receipt follows the resource-bearing image/catalogue owner, never a resource-free scalar directory recipe.
- A live GPU-only wrapper without an initializer or captured seed may lend the existing canonical surface from its original shared cache before borrowing Device. Use the exact pool incarnation, storage and texture description: physical keys use mapping zero; virtual keys use the original native Preparation's mapping epoch. A matching virtual cache entry already proved the complete canonical binding at publication. Mapping insertion cannot replace its rows, and removal advances the epoch. Qualify the external-initializer epoch and weak surface under image → shared-cache lock order. Install the lent surface under the image owner, then create its view through detached native preparation. This is storage ownership only; ordered alias and byte authority remain separate.

# Byte timing and lifetime

- Consume a seed only while installing the same incarnation's surface. It is an input to that installation, not renewed CPU authority or proof that later content is unchanged. Subsequent CPU/GPU writes still follow the shared coherency and producer receipts.
- A guarded CPU source keeps its original eager import on the ordered actor. Worker-side view creation must not move that read across an earlier guest writer, event dependency or alias cut.
- Keep each native view and capability tied to its creating device and original surface. Pending consumers retain those owners through physical completion; wrapper finalization or optional cache eviction cannot release them early.
- Detached shared-surface loans require the admitted metadata lease: packaged initialization advances the external epoch before its raw upload, and pool retirement/remapping require the exclusive lease. Keep misses, CPU-backed, initialized and captured-seed cases on their existing ordered path; qualify a virtual lookup only within its original admitted mapping scope. Native consumers then retain the original Surface through their usual physical-completion lifetime. Release the image lock before any fallback Device acquisition.
- Preserve construction failures at the original use. Reusing successful metadata must not turn a missing source, failed import or invalid view into a cached success.
- A captured sampled row may lend its already realized native view without performing input acquisition, upload, registration or view construction. An empty realized owner is a readiness miss. The selected operation still owns descriptor eligibility, device compatibility and current alias authority; unused catalogue alternatives do not supply those facts.

# Avoid

- Do not recapture bytes, reopen the broad Device owner or realize the image merely because another catalogue or packet asks for the same immutable view facts.
- Do not treat a seed, installed surface, shared packed lookup or live native view as permission to skip current alias authority and visibility work.
