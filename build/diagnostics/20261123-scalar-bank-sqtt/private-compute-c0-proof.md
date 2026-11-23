# Private indirect-compute C0 consumer qualification

## Change and acceptance boundary

The host now sets the existing `CBUF_IMMUTABLE` flag for the private C0 bank of
`ComputeIndirect`, identified by the compute stage and its exact
`(offset, size) = (4, 12)` driver patch. This flag selects the shader's existing
readonly constant-load arm. It describes what the consuming shader module may
write; it does not make the physical allocation permanently immutable.

The change preserves the writable physical slice, full-bank read use, logical
driver-patch qualification, original argument copy and all copy/read barriers.
Guest banks and other private patch shapes retain their previous flags. No
compiler code, shader ABI, cache identity or native artifact changes are needed.
This receipt records source proof and the before hardware observation. The real
build, normal forest run and matching after instruction sample remain acceptance
work; no performance improvement is claimed here.

Source base: `7f0cd468`. The owned runtime change is
`host/src/graphics/guest_shaders/resident/publication/banks.rs`.

## Current producer and alias authority

| Owner | Relevant contract |
|---|---|
| `host/src/graphics/guest_shaders/banks.rs` | Indirect compute C0 is logically `Bank::Bytes`; `Launch::driver_patch` selects the exact 12-byte dimension field at offset 4 for `ComputeIndirect`. Logical immutable-word selection still rejects these patched words. |
| `host/src/graphics/guest_shaders/resident/publication/banks.rs` | The indirect branch creates fresh private storage, returns the patch subspan, and retains the whole C0 slice as `PhysicalUse { write: false }`. The new flag applies only to that compute patch shape. |
| `host/src/graphics/guest_commands/compute.rs` | Current indirect argument admission precedes `copy_physical(arguments, driver, 12)`, which precedes `dispatch_indirect` in the same original recording. |
| `nvn/src/preparation/data.rs`, `nvn/src/physical.rs` | `private_data` produces `PhysicalSlice::private(span, true)`: no guest origin, private data, physically writable. It is not installed in the guest mapping directory. |
| `host/src/graphics/guest_shaders/resident/publication/windows.rs`, `resident/mappings.rs`, `roots.rs` | Guest global spans come from admitted guest ranges resolved through current device bindings. These owners do not insert the private C0 publication into the writable guest directory. |
| `ampere-spirv/src/emit/native/global_memory.rs`, `native/atomic.rs` | Guest stores and atomics resolve their guest address through that directory with the required write permission before producing a native pointer. Different BDA values alone are not used as a nonalias proof. |
| `ampere-spirv/src/emit/native/constants.rs`, `native/faults.rs` | Constant-bank operations load from C0. Function/workgroup scratch is separate storage; fault writes use the separately owned fault lane. Writable image descriptors do not expose the private shader-data arena. |

Thus the consumer module has no admitted write path to this live C0 allocation.
The earlier argument-copy producer is allowed to write it. The existing
`Bank::Guest` path remains alias-visible and does not acquire this flag.

## Native dependency and physical completion

The retained ownership proof is unchanged:

1. `nvn/src/physical.rs::copy_physical` validates destination writability and
   overlap, then records spans retaining both copy operands.
2. `nvn/src/execute/buffers.rs` excludes only private slices that are also
   non-writable. Keeping this C0 slice writable retains its compute read use
   (`SHADER_READ | UNIFORM_READ`) in the canonical hazard inputs.
3. `nvn/src/program/buffers.rs` declares the patch destination as
   `COPY / TRANSFER_WRITE`. `nvn/src/hazards/buffers.rs` and
   `hazards/access.rs` resolve the overlapping consumer to a buffer dependency
   from that copy to `COMPUTE_SHADER / MEMORY_READ`, covering the 12 patched bytes.
   `program/encode.rs` emits the dependency before the compute launch.
4. Cross-replay entry ordering in `hazards/access.rs` also waits for prior
   compute readers before the next patch writer. Other bank bytes retain their
   original CPU upload publication.
5. Copy and current launch owners retain the buffer. `nvn/src/device/submit.rs`
   retains the accepted program through its timeline receipt;
   `nvn/src/device.rs` drains only completed receipts. Arena reset/recycle in
   `nvn/src/upload_arena.rs` requires sole buffer ownership and the mapped epoch
   write lock.

Changing the physical slice to non-writable would incorrectly suppress the
copy/read hazard capture. This patch does not do that.

## SPIR-V, Vulkan and the installed RADV path

[SPIR-V NonWritable](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html)
constrains writes by the consuming module; an earlier synchronized producer does
not violate that promise. Its alias rules still require proof for converted
physical pointers. Here that proof comes from private allocation ownership and
the consumer's admitted mappings, descriptors and helper destinations.

[Vulkan access flags](https://docs.vulkan.org/refpages/latest/refpages/source/VkAccessFlagBits2.html)
define `MEMORY_READ` as the valid read accesses in the destination stage. The
existing compute destination therefore covers the readonly scalar load as well
as the previous vector load.

The installed driver is Mesa 26.2.5. The official release source was inspected
locally at `/home/igorw/.cache/zelda-tools/mesa-26.2.5-selected/mesa-26.2.5/`;
the GitLab web fetch was blocked, so the local file hashes identify the checked
source.

| Official source | SHA-256 | Relevant implementation |
|---|---|---|
| [radv_cmd_buffer.c](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/vulkan/radv_cmd_buffer.c) | `e87a50baf5412525a205714cb83c6bfbae96359048ea816f27cc26f8c860d542` | Destination accesses expand at line 7775. Uniform reads invalidate scalar/vector caches at 7809–7811; ACO buffer storage reads invalidate scalar cache at 7832–7839. Transfer writes flush L2 at 7748–7756. |
| [radv_cs.c](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/vulkan/radv_cs.c) | `a92007fe6487d4c14fb8ef6064476f2b152c16679c429ef8b001d43c5857d855` | GFX12 uses the GFX10+ cache-flush path (250–253). `INV_SCACHE` sets `GLK_INV` and the SMEM invalidation marker (52–55); the resulting cache-control bits are emitted with `ACQUIRE_MEM` (210–211). |

These paths support the existing dependency for the new scalar consumer. The
patch adds no blanket barrier or extra device-wide synchronization.

## Executed before evidence

The adjacent [before receipt](active-indirect-c0-before.md) and JSON were committed
as `8723cf52eb3a90d33af2429384265f089ccdf106`. The same-run map joins API PSO
`4f9709948d5ad88d` to artifact
`3ca6f617b851c81a6c04a5735e8c51fa52e97c3176a4ca87a76354c16fb1445e`
and Source
`e56708812c5f7f49139149397d651cec85e3764b64e7a0d77fbb89e407eeabef`.

RGP frame4378 event3480 is an actual `vkCmdDispatchIndirect(2817, 1, 1)`.
Across its 69 sampled waves out of 8,451, the 84 paired C0 sites show 5,927 flag
tests, 5,927 mutable data-load hits and zero readonly data-load hits. This
establishes the executed branch that the host qualification changes. Its
approximately 4.94% summed displayed C0 wait issue cost is a sampled instruction
statistic, not a total shader-time or FPS estimate.

The after gate must establish readonly bank-data execution on this current
qualified indirect path, while preserving successful scene execution and fault
behavior. The earlier intermittent closing-pool incident remains unattributed;
this flag change is not presented as a fix for it.
