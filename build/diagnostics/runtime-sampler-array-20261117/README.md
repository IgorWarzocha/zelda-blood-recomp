# Runtime hardware sampler array validation

Ampere source checkpoint: `9bdbde09fb0e3ca510c52f0c5259816091794c2a`.
Shader source checkpoint: `5de3f93361fe14d5045f5398c8411ee917b780bc`.
Publication PRs are 161 and 162. Ancestry merges contain the same reviewed
source. The Vulkan and NVN parts of the series complete actual live occupancy
validation before the integrating owner builds or runs the combined route.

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

## Prepared validation

After the integrating owner builds the complete series, run validate.py with
absolute --producer, --validator, --source-root, --compiler and a fresh --out.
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

Source bytes and SPIR-V stay private beneath --out. Only result.json is suitable
for a subsequent evidence commit. This checkpoint prepares the comparison.
No compiler, SPIR-V validator or GPU has been invoked for this sampler series.
