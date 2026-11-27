//! Guest builder bytes are copyable; live allocations and incarnations are not.
mod abi;
pub(super) use abi::invoke as invoke_abi;
mod coherency;
mod descriptor;
pub(in crate::graphics) mod lineage;
mod pointers;
mod pool;
mod predicate;
mod preparation;
mod raw_words;
mod read_owner;
pub(super) use pointers::{PointerHistory, PointerWitness};
pub(super) use predicate::{DeviceWords, Operand, Ordered as OrderedPredicate, PredicatePrefix};
pub(in crate::graphics) use preparation::{PointerRange, ReadResources};
mod residency;
mod retirement;
pub(in crate::graphics) use retirement::PoolUse;
mod texture;

pub(in crate::graphics) fn alias_provenance_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("ZELDA_NVN_ALIAS_PROVENANCE").as_deref() == Ok("1"))
}

use super::{
    BootFault, fault,
    native_backend::{Call, GuestDevice},
};

#[derive(Default)]
pub(super) struct Resources {
    pools: pool::Pools,
    space: Option<crate::map::SharedSpace>,
    coherence: coherency::Coherence,
    textures: texture::Textures,
    descriptors: descriptor::Descriptors,
    images: residency::Registry,
    aliases: residency::Aliases,
}

/// Submission-time choices plus the original mutable CPU authority owner.
pub(in crate::graphics) struct ReadOwners {
    pools: pool::ReadPools,
    space: Option<crate::map::SharedSpace>,
    descriptors: std::sync::Arc<descriptor::Book>,
    authority: coherency::Authority,
    images: residency::Registry,
    scope: std::sync::Arc<descriptor::Scope>,
}

impl Resources {
    /// Nominate a canonical guest CPU address for a private hardware
    /// watchpoint. The same live physical interval must back both addresses.
    /// No byte read, publication, or new authority is performed.
    pub(in crate::graphics) fn projection_watch_address(
        &self,
        input: &nvn::PhysicalSlice,
    ) -> Option<u64> {
        let guest = input.diagnostic_guest_address()?;
        let logical = self.pools.find(guest, input.size())?;
        let storage = self
            .pools
            .contiguous_storage(logical, guest, input.size())?;
        if !logical.is_live()
            || !storage.pool.is_live()
            || !input.mappings_current()
            || storage
                .pool
                .physical(storage.offset, storage.bytes)
                .ok()?
                .address()
                != input.address()
        {
            return None;
        }
        storage.pool.cpu()?.checked_add(storage.offset)
    }

    pub(in crate::graphics) fn read_owners(&self) -> Result<ReadOwners, BootFault> {
        let descriptors = self.descriptors.reader();
        let scope = descriptors.scope(&self.pools.descriptor_map.stamp())?;
        Ok(ReadOwners {
            pools: self.pools.reader(),
            space: self.space.clone(),
            descriptors,
            authority: self.coherence.authority.clone(),
            images: self.images.clone(),
            scope,
        })
    }
}

pub(in crate::graphics) use coherency::{
    BoundGate, EventValue, IssuePlan, IssuePreparation, NativeRawPage, NativeRawPublication,
    PagePublication, PlanProjection, PreparedIssue, Sample,
};
pub(super) use descriptor::{
    Cached as DescriptorCached, DescriptorIdentity, DescriptorPool, DescriptorStamp,
    DescriptorTexture, DescriptorWitness, Scope as DescriptorScope, TexturePage, TexturePageKey,
    TexturePageSource,
};
pub(super) use pool::EventWord;
pub(in crate::graphics) use pool::{BufferDirectory, BufferObjects};
pub(super) use residency::SceneImageKey;
pub(in crate::graphics) use texture::UnpackagedTexture;
pub(super) use texture::{ClearRegion, PreparedTextureView, TextureBinding, TextureUsage};

pub(super) fn invoke(
    guest: &mut GuestDevice,
    call: &mut Call<'_>,
    name: &str,
) -> Result<bool, BootFault> {
    if name == "nvnMemoryPoolFinalize" && retirement::begin(guest, call)? {
        return Ok(true);
    }
    let state = &mut guest.resources;
    if state.pool_call(&mut guest.device, call, name)? {
        return Ok(true);
    }
    if state.texture_call(&mut guest.device, call, name)? {
        return Ok(true);
    }
    state.descriptor_call(call, name)
}

fn unsupported(name: &str, feature: impl std::fmt::Display) -> BootFault {
    fault(format!("{name}: unsupported {feature}"))
}

fn add(address: u64, offset: u64) -> Result<u64, BootFault> {
    address
        .checked_add(offset)
        .ok_or_else(|| fault(("NVN address overflow", address, offset)))
}

fn fit(offset: u64, size: u64, limit: u64) -> Result<(), BootFault> {
    if offset.checked_add(size).is_none_or(|end| end > limit) {
        return Err(fault((
            "NVN storage range out of bounds",
            offset,
            size,
            limit,
        )));
    }
    Ok(())
}

fn length(bytes: u64) -> Result<usize, BootFault> {
    usize::try_from(bytes).map_err(fault)
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}

fn put64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn put32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
