use super::*;
use nvn::scene::{PostprocessLineage, PostprocessRange};

/// Canonical address identifies the physical pool, not a virtual wrapper or
/// a Vulkan view. Reusing that address never reuses the pool incarnation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(in crate::graphics) struct SceneImageKey {
    pub backing: u64,
    pub generation: u64,
    pub offset: u64,
    pub size: u64,
}

impl Resources {
    pub(in crate::graphics) fn scene_image_key(
        &self,
        surface: &nvn::Surface,
    ) -> Result<Option<SceneImageKey>, BootFault> {
        self.images.scene_identity(&self.pools, surface)
    }

    pub(in crate::graphics) fn set_postprocess_lineage(
        &mut self,
        lineage: Option<PostprocessLineage>,
    ) {
        self.aliases.postprocess_lineage = lineage;
    }

    pub(in crate::graphics) fn postprocess_image_backings(
        &self,
        surface: &nvn::Surface,
    ) -> Vec<PostprocessRange> {
        let Ok(entries) = self.images.0.lock() else {
            return Vec::new();
        };
        let Some(owner) = entries
            .owners
            .get(&surface.identity())
            .filter(|o| o.pool.is_live())
        else {
            return Vec::new();
        };
        self.pools
            .device_backings(&owner.pool, owner.storage, owner.layout.size)
            .into_iter()
            .filter_map(postprocess_backing)
            .collect()
    }

    pub(in crate::graphics) fn postprocess_raw_backings(
        &self,
        address: u64,
        bytes: u64,
    ) -> Vec<PostprocessRange> {
        self.pools
            .storage_spans(address, bytes)
            .unwrap_or_default()
            .into_iter()
            .filter_map(postprocess_backing)
            .collect()
    }
}

fn postprocess_backing(
    span: crate::graphics::guest_memory::pool::StorageSpan,
) -> Option<PostprocessRange> {
    if !span.pool.is_live() {
        return None;
    }
    let physical = span.pool.physical(span.offset, span.bytes).ok()?.address();
    let cpu = span.pool.cpu().map(|base| {
        let start = base + span.offset;
        start..start + span.bytes
    });
    Some(PostprocessRange {
        physical: physical..physical + span.bytes,
        cpu,
        generation: span.pool.serial,
    })
}

impl Registry {
    fn scene_identity(
        &self,
        pools: &Pools,
        surface: &nvn::Surface,
    ) -> Result<Option<SceneImageKey>, BootFault> {
        let mut entries = self.0.lock().map_err(fault)?;
        let Some(owner) = entries.owners.get_mut(&surface.identity()) else {
            return Ok(None);
        };
        if !owner.pool.is_live() {
            return Err(fault("FSR cannot consume a retired NVN texture backing"));
        }
        let revision = if owner.pool.is_virtual() {
            pools.descriptor_map_revision()
        } else {
            0
        };
        if let Some((version, key)) = owner.scene_key
            && version == revision
        {
            return Ok(key);
        }
        let key = pools
            .contiguous_storage(&owner.pool, owner.storage, owner.layout.size)
            .map(|span| SceneImageKey {
                backing: span.pool.address,
                generation: span.pool.serial,
                offset: span.offset,
                size: span.bytes,
            });
        owner.scene_key = Some((revision, key));
        Ok(key)
    }
}
