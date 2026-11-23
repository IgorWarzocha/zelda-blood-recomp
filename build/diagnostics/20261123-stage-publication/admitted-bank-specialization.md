# Admitted constant-bank specialization

The host now supplies `Specialization.readonly_constant_banks` from the original
stage capture, before native executable selection. This is a per-consuming-module
memory promise. It does not make the physical allocation permanently immutable.

## Producer and qualification

`State::capture_template` captures the original `Banks` before selecting a
material executable. Its retained `Program.analysis` already contains the native
constant-use product. The alternate recipe path has the same facts in
`planning::Plan` before `Material::executable`; it uses the same helper.

`Banks::readonly_constant_banks` visits `Analysis.native_constants`, whose bounded,
deduplicated bank ordinals come from `ampere-spirv/src/analysis/constants.rs`.
That source product preserves indexed, partial, vector and unknown reads. It
excludes the proved scalar vertex first-instance load lowered to BaseInstance.
The original logical `Analysis.constants` and captured Banks are unchanged for
CPU descriptor, pointer and scene consumers. A bank with no emitted memory read
contributes no specialization bit.

| Current admitted bank | Read-only bit |
| --- | --- |
| Source-owned constant storage | Set |
| Nonempty private Bytes without a remaining physical C0 patch | Set |
| Compute C0 with the ordered indirect argument patch at bytes4..16 | Set |
| C0 with a remaining graphics or mesh physical patch | Clear |
| Guest-backed, Empty or empty Bytes | Clear |

The remaining patch decision uses the same original
`Analysis.first_instance_constant` that is copied to the emitted Interface.
The indirect-compute exception preserves its already-proved ordering: the
argument copy precedes the consuming module, which cannot write or guest-alias
the private C0 storage. PhysicalSlice remains writable, its shader use remains
read-only, and the original full-bank read use and exact 12-byte copy remain.

## Existing owners carry the new fact

The immutable material's existing executable key includes this mask alongside
Source, static graphics interface and creating capabilities. The existing
StageTemplate cross-material Signature includes it alongside exact descriptor
types. Both producers initialize the native specialization with that same mask.
No new cache, resource-bearing variant owner, history or preparation pass exists.

Alternate recipe hits keep their existing exact source/launch/binding and current
descriptor/pointer qualifications, so they lend the same captured bank policy
without another scan. Procedure invocations compute their new mask from their
current admitted Banks; equal descriptor declarations alone cannot lend an
executable with a different policy.

This host change does not edit bank publication, guest mapping/alias admission,
producer barriers, fault checks or physical completion lifetimes. Compiler
lowering and serialized request identity are a coordinated dependency owned by
the integrating compiler pass. Default or explicitly decoded legacy masks remain
zero and choose the conservative mutable load path.

## Validation boundary

Host source was formatted and checked for patch/line-limit consistency. No
independent build, test, synthetic workload or game was run for this component.
The assembled compiler and host migration requires the actual Zelda build and
workload gate. Smaller generated code and the resulting GPU/FPS effect remain
separate measurements.
