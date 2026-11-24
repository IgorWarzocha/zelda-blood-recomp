# Retained vertex admission and native instance divisors

The vertex declaration owns immutable fetch geometry. Draws still own current
buffers, mappings, indices, counts and first-instance values. This implements
the native geometry part of the Echora sampler/geometry checklist without
changing shader positions or guessing visibility.

## Native divisor contract

Adapter selection already requires Vulkan 1.4. Device creation queries and
enables the promoted vertex-attribute-divisor feature alongside dynamic vertex
input, retaining `maxVertexAttribDivisor` and
`supportsNonZeroFirstInstance`. The pinned Ash bindings expose the promoted
structures under their KHR aliases. No zero-divisor feature is enabled: guest
NVN divisor zero selects per-vertex input; a positive divisor selects
per-instance input.

Guest stream declarations preserve every positive divisor into
`VkVertexInputBindingDescription2EXT`. Values above the enabled device limit
still decline. Devices without dynamic vertex input keep the existing static
divisor-one path. A device that cannot combine a nonunit divisor with nonzero
`firstInstance` admits only direct draws with a proved zero value; an indirect
argument remains on the GPU and declines that unsupported combination.

For an instance binding, the final fetched element is:

`firstInstance + floor((instanceCount - 1) / divisor)`

The divisor applies to the relative instance, not to `firstInstance`. The
retained fetch window uses this exact rule. Indexed vertex numbers and
device-written indirect arguments keep their conservative live binding
extent, without a speculative CPU download.

The native constraints follow Vulkan's
[dynamic vertex binding declaration](https://docs.vulkan.org/refpages/latest/refpages/source/VkVertexInputBindingDescription2EXT.html),
[divisor properties](https://docs.vulkan.org/refpages/latest/refpages/source/VkPhysicalDeviceVertexAttributeDivisorProperties.html)
and [vertex input address calculation](https://docs.vulkan.org/spec/latest/chapters/fxvertex.html).

## One scalar owner and one format-width helper

`nvn::VertexInput` admits binding/attribute uniqueness, device limits, exact
`VERTEX_BUFFER` format support and fetch widths when its original input-layout
owner is created. It retains the logical-device identity so another device
cannot borrow the admission. The layout key already contains stream stride
and divisor; a changed declaration selects a new owner.

Generated-command identity now retains that same scalar owner. The usual
comparison is pointer equality. A separately wrapped declaration compares its
exact binding, stride, rate, divisor, location, format and offset. The shared
budget charges the original allocation once. It retains no Vulkan buffer,
image, descriptor, device context or guest-byte authority.

`vk::graphics::vertex_format_bytes` is the shared byte-width definition for
native fetch windows and renderer preflight. It includes core packed formats
that the former renderer table omitted. Format width never establishes actual
device support. An unknown extension width keeps the previous conservative
binding or diagnostic route.

The renderer pipeline retains attributes grouped by binding, their widths and
the maximum attribute end. An ordinary valid draw checks one aggregate range
per binding, instead of rediscovering attribute membership and walking every
attribute. A failed aggregate revisits the original rows in their original
order to preserve diagnostics and first faults. Current buffer existence,
declared extents, duplicate bindings and live bounds remain draw-local.

## Zero counts and indirect draws

A direct draw with zero vertices or instances performs no vertex fetch.
Preflight keeps its structural binding checks and original recorded operation,
including query and completion effects, but does not subtract one from a zero
count. GPU-indirect draws do not derive a vertex range from unused CPU count
fields. Their actual argument bytes remain the ordered device input.

## Validation and remaining acceptance

The changes pass scoped `cargo check -p nvn --locked --offline` and
`cargo check -p host --locked --offline` builds with Rust 1.100.0 and the
original shader build scripts. They require no synthetic
inputs or game execution. Desktop acceptance still needs reached ordinary,
indexed and indirect draws with their real stream declarations, plus visual
comparison of the original scene. This source change makes no FPS or foliage
visibility claim.
