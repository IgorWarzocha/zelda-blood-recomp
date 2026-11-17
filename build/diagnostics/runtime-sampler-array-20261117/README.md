# Runtime hardware sampler array validation

Ampere source checkpoint: `9bdbde09fb0e3ca510c52f0c5259816091794c2a`.
Shader source checkpoint: `5de3f93361fe14d5045f5398c8411ee917b780bc`.
Publication PRs are 161 and 162. Ancestry merges contain the same reviewed
source. Build14 compiled the combined Ampere, shader, Vulkan and NVN series.
All five captured requests passed typed compiler and SPIR-V validation.

## Captured inputs

All five records below are existing authenticated TKNGFX04 requests in the
normal native-source cache. No record is synthesized by changing guest values,
image membership, wrapping policy or target facts. captured-inputs.json records
their exact identities and the shared-predicate results from read-only decoding.

| Case | Request prefix | Source prefix | Image groups | Actual samplers | Subgroup | Runtime sampler eligible |
| --- | --- | --- | ---: | ---: | ---: | --- |
| native171 | 6c519bb5 | 523d6ce3 | 7 | 171 | 32 | Yes |
| native170 | 05016a2b | 523d6ce3 | 7 | 170 | 32 | Yes |
| broad170 | 9faf6bb8 | ac71e1fc | 7 | 170 | 32 | Yes |
| narrow6 | 1f903c5d | ac71e1fc | 4 | 6 | 32 | Yes |
| singleton1 | 3793e767 | 1aad881f | 1 | 1 | 64 | No |

The first pair has the same canonical image interface after the already
established runtime-image normalization. Its actual hardware sampler vectors
meet the complete new predicate. The Run13 pair has genuinely different image
groups and must remain distinct. The recorded singleton is an existing fallback
case. Its subgroup 64 remains unchanged, independently of the fragments' 32.

## Compiler and runtime boundary

The shared runtime-sampler predicate requires the enabled header-based image
directory, reserved sampler binding, 2 to 4096 descriptors, a complete policy
vector and hardware-native modes on every axis. The canonical representative
has count 2 with two native policy rows. It is a valid compiler interface.
It does not describe the live descriptor population.

The emitted sampler has separate descriptor-count state. Runtime lookup reads
the real immutable header interval, validates sampler12 occupancy, and checks
the selected element against that real count. Header-bearing ranges cannot
take the singleton path. The invocation-local cache keeps an already checked
element for the exact handle and never narrows the search to canonical count 2.
Two native policy rows generate no software wrap tree or fallback fault for
higher valid elements. The actual selected Vulkan sampler owns wrapping.

NVN retains actual admission plans for resource and directory construction.
Its canonical artifact supplies executable declarations only. Runtime resource
validation still owns counts, holes, duplicates, resource kinds and lifetime.
Unqualified sampler forms retain exact counts and their prior behavior.

## Validation method

Run validate.py with absolute --producer, --validator, --source-root, --compiler
and a fresh --out after building the complete series.
The helper verifies the new compiler identity and uses five independent empty
cache roots. Each ordinary exact-record job receives the original source, ABI,
optimizer policy and specialization bytes with only the compiler ID updated.
The copied source envelopes and links are authenticated again by the Rust
worker. The helper pins the already reviewed PR159 comparison utilities by hash.

All jobs share one 60-second measured window and run sequentially. Each worker
has a 1 GiB address-space/tool budget and 30-second child limit. The integrating
owner additionally wraps the whole helper in its aggregate resource envelope.
There is no GPU or game launch in this comparison.

Each artifact passes ordinary typed Rust validation, envelope/fingerprint
checks and spirv-val with the captured Vulkan 1.4 dynamic-offset allowance.
The helper inspects sampler variable types in the actual emitted SPIR-V.
It requires runtime sampler arrays for the four eligible records and a fixed
one-element sampler array for the singleton. The first pair must return the
same canonical key, fingerprint and complete interface bytes. The real image
group change must return a different canonical key.

Source bytes and SPIR-V stay private beneath --out. The published
typed-comparison.json is the exact result.json produced by Build14 validation.
comparison-provenance.json retains the build, source tree, tool hashes, exact
command and resource limits. This receipt covers compiler artifacts.

## Build14 result

The combined release build passed in 169.526 seconds from source
`b2abd771de32d14c7ddd6c619e6cf27d46ce8806`, tree
`e4b09b17ce1d518a8f9b9c7ed01f520b8e59906b`. Its compiler identity changed to
`7eb1a50c17dfcf2fd3fb98fa516dce5ef413e7e449db5ada79f709d13c4b5089`.
The five-case comparison completed in 3114.413 milliseconds under the owner's
2 GiB aggregate limit with zero swap, a 1 GiB worker address-space limit and
one 60-second combined window. Each case used its own initially empty cache.

| Actual case | Sampler declaration | Canonical key prefix | SPIR-V words | Result |
| --- | --- | --- | ---: | --- |
| native171 | RuntimeArray | 11e6d1b9 | 73,874 | Typed validation and spirv-val passed |
| native170 | RuntimeArray | 11e6d1b9 | 73,874 | Same canonical key, fingerprint and full interface |
| broad170 | RuntimeArray | 1820f143 | 77,725 | Typed validation and spirv-val passed |
| narrow6 | RuntimeArray | 6241f2b2 | 72,650 | Image-interface distinction retained |
| singleton1 | Array of 1 | 761cda62 | 29,078 | Fixed-count fallback retained |

The shared 171/170 product fingerprint is
`fd499713d01bccdd94a4ee6b4d5146f4efc3c73b28ea80c331e168dd61b42850`.
Both independently generated artifact files also have the same SHA-256.
The actual counts and hardware policies remain in the authenticated input
records. No live descriptor membership follows from this compiler equivalence.
The normal game run is a separate acceptance step.

## Run14 runtime observation

The frozen combined build reached title, Options and the forest save-load flow.
Startup installed 494 graphics products from 1,269 retained recipes, with no
unavailable current products; another 121 bounded vertex-family products were
owner-installed. The exact Options window remained below target: median 39.7 FPS
including the initial dip, compared with 74.1 FPS on title and 74.3 FPS after return.

The forest did not load. The run exited at a required built-in mesh-argument
converter: direct compute memory admission returned Pending before the driver
was entered, and the existing call path converted it to Renderer(Memory).
The converter was still lazily created on the first indirect mesh draw. Its
startup owner-installation fix is separate from sampler normalization.

[run14-runtime.json](run14-runtime.json) contains the frozen source/executable
identity, exact log hash and line receipts, scene hashes, input events and
terminal admission values. No forest, stable-60-FPS or audio-sync success is claimed.
