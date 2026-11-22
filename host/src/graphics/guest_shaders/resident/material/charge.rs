//! Refresh after lazy realization, not on every unchanged recipe hit.
use super::*;
use nvn::metadata::arc;
use std::mem::size_of;
use std::sync::atomic::Ordering;
impl Material {
    pub(in crate::graphics::guest_shaders) fn metadata_revision(&self) -> usize {
        self.metadata_revision.load(Ordering::Acquire)
    }
    pub(super) fn metadata_changed(&self) {
        self.metadata_revision.fetch_add(1, Ordering::Release);
    }
    pub(in crate::graphics::guest_shaders) fn private_bytes(&self) -> usize {
        let mut bytes = size_of::<Self>()
            + 2 * size_of::<usize>()
            + self.descriptors.private_bytes()
            + self.executables.capacity_bytes()
            + self.qualify.as_ref().map_or(0, |p| p.private_bytes());
        for native in self.native.iter().filter_map(OnceLock::get) {
            bytes += arc(&native.materials)
                + native
                    .materials
                    .iter()
                    .map(DescriptorMaterial::private_metadata_bytes)
                    .sum::<usize>()
                + native
                    .selector
                    .as_ref()
                    .map_or(0, |s| s.private_bytes(&self.descriptors));
        }
        for lookup in self.directory.iter().filter_map(OnceLock::get) {
            bytes += lookup.template.capacity()
                + lookup.guards.capacity() * size_of::<(u64, u64)>()
                + lookup.rows.capacity() * size_of::<PhysicalSlice>();
        }
        bytes
    }
    pub(in crate::graphics::guest_shaders) fn shared_texture_effects(
        &self,
    ) -> impl Iterator<Item = &Arc<nvn::TextureEffects>> {
        self.native
            .iter()
            .filter_map(OnceLock::get)
            .flat_map(|native| native.materials.iter())
            .flat_map(DescriptorMaterial::shared_texture_effects)
    }
    pub(in crate::graphics::guest_shaders) fn storage(&self) -> Vec<nvn::AllocationWitness> {
        let mut storage = Vec::<nvn::AllocationWitness>::new();
        for slice in self
            .directory
            .iter()
            .filter_map(OnceLock::get)
            .flat_map(|v| v.resident.iter().chain(v.rows.iter()))
        {
            let owner = slice.allocation_witness();
            if !storage
                .iter()
                .any(|prior| prior.identity() == owner.identity())
            {
                storage.push(owner);
            }
        }
        storage
    }
}
