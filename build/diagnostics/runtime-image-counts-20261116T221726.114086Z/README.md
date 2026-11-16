# Actual runtime sampled-image validation

Passed once against integrated source c93005dc2641dc82aa9a1cc462ae819b0894e91d.
Producer SHA-256: 263001c15748016f5000b4a92dbb8840fd4ba7c246beabfce24c9d91d529467a.
Compiler: ed6564ef0e149ff9e37d9a61bae1759e27ae78c3ca215ac9232b1d494b0a7924.

The two authenticated captured requests use source
7e3de7d9aedd734f2954e0d81562487bf4288138f84094b8de17b1f3b247e81f.
Their first sampled group contains 14,824 and 32,768 entries respectively;
16,384 was the old startup padding of the first request. Actual counts and
all source/type facts were retained, with compiler/device/runtime mode updated.

| Operation | Wall time | Result |
|---|---:|---|
| Prior request, empty private cache | 315.344 ms | One compile |
| Later request, shared private cache | 33.144 ms | Cache hit; no compile |
| Later request, independent empty cache | 315.407 ms | One compile |

All three complete artifacts have SHA-256
8f40be53c76a6aaee52ad4126e95a6f9a52b46799a6333560c15ec3a0091aca8.
Both fresh outputs passed spirv-val for vulkan1.4. They contain 46,449 words,
RuntimeDescriptorArray capability 5302, and sampled runtime bindings 1024–1028.
The shared canonical key is
22d9244517ef57e828c4ae2d4b375a3d6b23aa2877c138ec45269a1335a704ed.

Total measured work was 811.425 ms within the prepared 60-second ceiling.
The 1 GiB scope peaked at 113,983,488 bytes (108.7 MiB); high/max/OOM events
were zero. The owned child slice is inactive after cleanup.

This proves compiler artifact equivalence and typed cache reuse for this actual
pair. It does not prove Vulkan execution, rendered correctness, forest loading,
or gameplay performance. No GPU or game run was performed.

The compact result JSON preserves the full validation metadata. Empty validator
stdout/stderr files are included as collected; the validation command checks
both exit codes before reporting success. The staged source closures, binary
requests, artifact caches and emitted SPIR-V remain private and are excluded.
