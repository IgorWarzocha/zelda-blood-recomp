- Captures are evidence about actual native operations. An exact shader source,
  bound descriptor alternative or successful readback does not prove a glyph,
  menu, executed descriptor selection or contribution to the final frame.
- Keep exact extent/format target selection. Record the selected draw area,
  attachment view format and actual native plane. `frame_dump.rs` validates
  selector combinations and capture budgets.
- Retain image-view specifications at native view creation. Capture absolute
  mip/layer planes within that view, never a guessed allocation-level zero plane.
  Raw bytes do not apply sampling, filtering, view swizzles or transfer decoding.
  Native BC blocks stay compressed. Already-decoded ASTC and expanded RGB native
  pixels must identify that representation and the actual native format.
- Share capture budgets across input and output copies. Report every omission;
  deduplicate by image, immutable generation, absolute mip and layer.
- Copy operation inputs before the draw and its target afterwards. Bind private
  tickets to their real submission and validate physical completion plus older
  shader faults before CPU observation. Source ancestry may read only unchanged
  retained generations. Missing input data remains explicitly incomplete.
- Frame-dump configuration disables persistent exact-owner image sharing from
  startup. Keep that policy visible in capture metadata. Do not remove the guard
  or treat capture runs as normal alias behaviour or performance acceptance.

- Captured ImageInput guest texture handles come only from the exact admitted
  Plan retained by that Prepared attempt, using its stage-local binding and
  element. Preserve known handle zero; report padding, sampler-only bindings,
  absent capture ownership and private fork gaps as None. A handle is a bound
  alternative, not proof of shader selection or pixel contribution. Frame
  capture alone may extend that existing Arc through the operation; ordinary
  preparation retains no extra Plan owner. Never reconstruct this join from
  a later global cache, descriptor registration or guest-memory observation.

- A captured native image may retain one flat post-native-operation witness on
  its Texture owner while frame capture is pending, including the untriggered
  manual interval. Publish only exact native output image/generation tuples
  with an unambiguous operation owner; scene-enabled companion coverage is
  unavailable. Capture exposes the witness only while both native ID and
  Vulkan recording generation still match. Uploads, transfers, clears and
  unrecorded output classes cannot inherit an older witness after advancing
  that generation. Retirement drops the owner; exact native alias transfer
  may move it. Keep source/pipeline/command IDs and the observed post-operation
  prefix only, without Producer/Artifact ownership or recursive history. That
  prefix may include diagnostic work and is neither the operation's exact
  ticket nor physical completion or per-texel contribution proof.

- Only selected-operation sampled inputs may include exact native D32 depth
  planes. Require matching guest/native/view D32_SFLOAT, DEPTH-only, no format
  conversion or stencil, and the existing single-sample 2D/2D-array view bounds.
  Use that admitted view's aspect and immutable generation for its private
  pre-operation copy. A draw's depth attachment is not a substitute for a sampled
  depth binding. Present ancestry and selected color0 targets remain color-only;
  shared image/plane/byte limits and physical/fault completion rules still apply.

- Selected physical-input metadata may project the same Prepared fault owner's
  immutable bound facts, only under the existing input-capture gate. Never clone
  its outer NativeContext Arc here: native_launch still requires unique ownership
  to attach launch facts. Capture only bounded geometry/observations, sharing
  immutable published producer identities rather than the mutable context owner.
  Match source, native stage and fresh root-state buffer before formatting; a
  retry or fork without that owner is explicitly unavailable. Preserve the
  original four-bound provenance limit and flat bounded capture/invalidation/
  producer identities with omitted counts. These are preparation-time
  observations, not accepted-source, executed-access or completion proofs.
  Physical input copies and fault-checked tickets keep their existing authority.
  Never reconstruct a guest UBO address from a native buffer ID or later RAM.

- Only selected-operation sampled inputs may include 3D color volumes. Require
  guest 3D, native TYPE_3D, single sample, COLOR-only, no conversion/expanded
  representation, matching guest/native/view format, and base array layer zero
  with one layer. One selected subresource is the complete absolute mip volume;
  depth slices are not array layers. Charge checked native row bytes times block
  rows times mip depth, and report depth, row/slice strides, aspect and full-volume
  scope. Operation inputs allow 16 image generations; present ancestry stays at
  8. Both retain the 256-subresource and shared 64 MiB limits with explicit
  omissions. Preserve existing pre-operation copies, exact generation checks,
  private ticket lifetime, submitted coverage and physical/fault completion.
