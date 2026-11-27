//! Link the original operation-local material choices once, preserving exact
//! image rows and sparse selection whether preparation is required or optional.
use super::*;

impl AliasPoint {
    pub(in crate::graphics::guest_memory::residency::aliases) fn link(
        &self,
        selected: Vec<Option<Vec<usize>>>,
        device: &mut nvn::Device,
        images: &mut LinkImages<'_>,
        stats: &mut Stats,
    ) -> Result<Prepared, BootFault> {
        self.link_with(selected, images, stats, |material, selected| {
            material.resolve(device, selected).map(Some).map_err(fault)
        })?
        .ok_or_else(|| fault("required ordered material is unavailable"))
    }

    /// Only original successful view loans may enter this optional product.
    /// A cold selected row leaves the original CPU condition and fault owner.
    pub(in crate::graphics::guest_memory::residency::aliases) fn link_ready(
        &self,
        selected: Vec<Option<Vec<usize>>>,
        images: &mut LinkImages<'_>,
        stats: &mut Stats,
    ) -> Result<Result<Prepared, &'static str>, BootFault> {
        let mut prepared = Stats::default();
        let mut unavailable = "selected-material-cold";
        let result = self.link_with(selected, images, &mut prepared, |material, selected| {
            let binding = material.resolve_ready(selected).map_err(fault)?;
            if binding.is_none() && selected.is_none() {
                unavailable = "selected-input-unavailable";
            }
            Ok(binding)
        })?;
        if result.is_some() {
            stats.selected += prepared.selected;
            stats.ordered += prepared.ordered;
            stats.deferred += prepared.deferred;
            stats.omitted += prepared.omitted;
            stats.omitted_deferred += prepared.omitted_deferred;
            stats.reused_materials += prepared.reused_materials;
            stats.resolved_materials += prepared.resolved_materials;
            stats.full_materials += prepared.full_materials;
        }
        Ok(result.ok_or(unavailable))
    }

    fn link_with(
        &self,
        selected: Vec<Option<Vec<usize>>>,
        images: &mut LinkImages<'_>,
        stats: &mut Stats,
        mut resolve: impl FnMut(
            &nvn::DescriptorMaterial,
            Option<&[usize]>,
        ) -> Result<Option<nvn::MaterialBinding>, BootFault>,
    ) -> Result<Option<Prepared>, BootFault> {
        if selected.len() != self.materials.len() {
            return Err(fault("ordered material selection changed original groups"));
        }
        let mut bindings = Vec::new();
        let mut groups = Vec::with_capacity(selected.len());
        for (group_index, (group, selected)) in self.materials.iter().zip(selected).enumerate() {
            let ordered = group.material.ordered_count();
            if ordered != 0 {
                let binding = resolve(&group.material, selected.as_deref())?;
                if group.material.ordered_probe_join() {
                    let qualifier = group.qualifier.as_deref();
                    let material_slot = qualifier.map(|q| q.material());
                    let shader = qualifier.map(|q| q.source());
                    platform::frame_trace::event(
                        "nvn_ordered_material_owners",
                        format_args!(
                            "edge=source parent={} resolved={:?} point={} source_point={} group={group_index} material_slot={material_slot:?} shader={shader:02x?}",
                            group.material.identity(),
                            binding.as_ref().map(|b| b.material().identity()),
                            self.index,
                            self.source_point,
                        ),
                    );
                }
                let Some(binding) = binding else {
                    return Ok(None);
                };
                let replacement = images.resolve(binding.material())?;
                stats.ordered += ordered;
                stats.deferred += group.material.deferred_count();
                stats.omitted +=
                    group.material.descriptor_count() - binding.material().descriptor_count();
                stats.omitted_deferred += binding.omitted_deferred();
                stats.reused_materials += usize::from(binding.reused());
                stats.resolved_materials += 1;
                stats.full_materials += usize::from(selected.is_none());
                let surfaces = binding.selected_surfaces();
                stats.selected += surfaces.as_deref().map_or(0, <[u64]>::len);
                groups.push(Operands::Ordered {
                    replacement,
                    surfaces,
                });
                bindings.push(binding);
                continue;
            }
            let surfaces = selected.map(|slots| {
                let mut ids: Vec<_> = slots
                    .into_iter()
                    .filter_map(|slot| group.material.texture_identity(slot))
                    .collect();
                ids.sort_unstable();
                ids.dedup();
                stats.selected += ids.len();
                ids
            });
            groups.push(Operands::Existing(surfaces));
        }
        Ok(Some(Prepared { groups, bindings }))
    }
}
