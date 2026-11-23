# Sampled-group exceptions and pool-use qualification

## Proven source mismatch

SampledGroup represents optional catalogue rows. Its exceptions are supplied by concrete material descriptors at the same ordinals. The constructor validates unique in-range exceptions; lookup excludes them; slots excludes them; DescriptorMaterial::with_complete_arrays permits the corresponding concrete descriptor only when group.lookup returns None, and requires a read-only Texture with matching binding and element.

Before this correction, SampledGroup::surfaces returned every ready surface in the original SampledRows and refers_to inspected every captured row, including those exceptions. Thus the generic native material contract could report a pool used solely by a replaced catalogue row. Sealed publication also took that same overbroad ready-surface inventory through DescriptorMaterial::import_surfaces, so changing only refers_to would leave a second route.

The correction retains identity-sorted surface membership counts once on the original SampledRows. Group construction examines only the exception ordinals to determine which surfaces lose their last included row. It copies a filtered surface inventory only when that membership actually changes. It reuses the original inventory when the remaining rows still reference all original surfaces, retains a surface shared by an included row, and charges any new inventory. The same optional-row iterator supplies slots and captured-row storage queries. The existing import preparation receives the corrected inventory through surfaces(). Concrete mandatory descriptors continue to supply their own effects and pool-use references.

## Incident qualification

This mismatch is not yet attribution of closing pool 4036. The current host shared_sampled::lend path normally promotes a fixed row from the same retained catalogue entry into its concrete descriptor. A ready row is cloned directly; a captured row is realized from that original checked image. Therefore exception filtering can remove a redundant reference without removing the same pool's legitimate concrete reference. The failed-run receipt alone identified the closing pool, not the matching operation or predicate route. Failure-only ownership evidence is still required.

## Other predicates checked

- PoolUse::material memoizes immutable material identity only within one query for one original closing pool. Its cache is not retained across pool transitions.
- DescriptorMaterial::refers_to visits current surface arrays, concrete physical buffer uses, deferred sampled storage and ordered sampled groups. It does not inspect native binding products, selection-cache entries, retained command templates or idle physical views.
- Private CBUF publication slices use PhysicalSlice::prepared with origin=None. They have no old guest mapping for the query to follow; only their actual physical range can match. Guest-bound slices intentionally retain the original mapping witnesses even when their admitted byte range is narrowed.
- The pool-close guard and PoolUse ownership logic are unchanged. A matching current concrete descriptor, included optional row, image backing or mapped/physical buffer remains a pool use.

## Verification and source owners

rustfmt and git diff --check passed; sampled.rs remains below 500 lines. No build, game, Vulkan query, profiler workload or guard bypass was performed.

Relevant owners: nvn/src/descriptor/material/{sampled,inputs,resolve}.rs; nvn/src/descriptor/material.rs; host/src/graphics/guest_shaders/resident/material/shared_sampled.rs; host/src/graphics/guest_memory/retirement.rs; nvn/src/{physical,resource_use}.rs.

## Construction cost qualification

The host's material-selection Key includes Source, descriptor directories and captured words (stages/materials.rs), so changed material inputs can construct distinct resident Material owners while sharing one catalogue. Each Material caches native groups once per defer mode (resident/material.rs), and catalogue rows lend the same SampledRows publication. Counting full optional rows again for each group would therefore add an avoidable multiplier.

The final implementation computes ready-surface reference counts during SampledRows' original row pass and retains one usize per distinct ready surface, aligned with the sorted surface inventory. Each group checks only its exception rows, using binary search into that retained inventory; no full optional-row HashMap walk remains. Only a true inventory change requires copying the remaining unique surface references. The new count storage and any filtered inventory are included in retained metadata accounting.
