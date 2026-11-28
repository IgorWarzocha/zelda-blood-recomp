//! Link the original operation-local material choices once, preserving exact
//! image rows and sparse selection whether preparation is required or optional.
use super::*;

impl AliasPoint {
    pub(in crate::graphics::guest_memory::residency::aliases) fn link(
        &self,
        selected: Vec<Option<Vec<usize>>>,
        device: &mut nvn::Device,
        images: &mut LinkImages<'_>,
    ) -> Result<Prepared, BootFault> {
        self.link_with(selected, images, |material, selected| {
            material.resolve(device, selected).map(Some).map_err(fault)
        })?
        .ok_or_else(|| fault("required ordered material is unavailable"))
    }

    /// A cold selected row is realized at this ordered point, the same work
    /// an unconditional body performs. A realization error stays with the
    /// original CPU condition and fault owner, never with the gated body.
    pub(in crate::graphics::guest_memory::residency::aliases) fn link_ready(
        &self,
        selected: Vec<Option<Vec<usize>>>,
        device: &mut nvn::Device,
        images: &mut LinkImages<'_>,
    ) -> Result<Result<Prepared, &'static str>, BootFault> {
        let mut unavailable = "selected-material-cold";
        let result = self.link_with(selected, images, |material, selected| {
            if let Some(binding) = material.resolve_ready(selected).map_err(fault)? {
                return Ok(Some(binding));
            }
            if selected.is_none() {
                unavailable = "selected-input-unavailable";
                return Ok(None);
            }
            Ok(material.resolve(device, selected).ok())
        })?;
        Ok(result.ok_or(unavailable))
    }

    fn link_with(
        &self,
        selected: Vec<Option<Vec<usize>>>,
        images: &mut LinkImages<'_>,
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
        for (group, selected) in self.materials.iter().zip(selected) {
            if group.material.ordered_count() != 0 {
                let Some(binding) = resolve(&group.material, selected.as_deref())? else {
                    return Ok(None);
                };
                let replacement = images.resolve(binding.material())?;
                let surfaces = binding.selected_surfaces();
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
                ids
            });
            groups.push(Operands::Existing(surfaces));
        }
        Ok(Some(Prepared { groups, bindings }))
    }
}
