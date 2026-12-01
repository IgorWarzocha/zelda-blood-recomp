//! Guest builder bytes are copyable; live allocations and incarnations are not.
mod abi {
    //! CPU-resident SDK object fields are guest memory, not mutable GPU state.
    use super::*;

    pub(in crate::graphics) fn invoke(call: &mut Call<'_>, name: &str) -> Result<bool, BootFault> {
        if let Some(op) = name.strip_prefix("nvnTextureView") {
            texture::view::sdk(call, op)?;
            return Ok(true);
        }
        if let Some(op) = name.strip_prefix("nvnTextureBuilder") {
            texture::builder::sdk(call, op)?;
            return Ok(true);
        }
        let x = call.cpu.x;
        let obj = x[0];
        let result = match name {
            "nvnMemoryPoolBuilderSetDefaults" | "nvnBufferBuilderSetDefaults" => {
                call.write(obj, &[0; 32])?;
                None
            }
            "nvnMemoryPoolBuilderSetDevice" | "nvnBufferBuilderSetDevice" => {
                call.write(obj, &x[1].to_le_bytes())?;
                None
            }
            "nvnMemoryPoolBuilderSetFlags" => {
                call.write(add(obj, 24)?, &(x[1] as u32).to_le_bytes())?;
                None
            }
            "nvnMemoryPoolBuilderSetStorage" | "nvnBufferBuilderSetStorage" => {
                let n = if name.starts_with("nvnBuffer") { 4 } else { 3 };
                let bytes: Vec<_> = x[1..n].iter().flat_map(|v| v.to_le_bytes()).collect();
                call.write(add(obj, 8)?, &bytes)?;
                None
            }
            "nvnMemoryPoolBuilderGetDevice" | "nvnBufferBuilderGetDevice" => {
                Some(u64_at(&call.read(obj, 8)?, 0))
            }
            "nvnMemoryPoolBuilderGetMemory"
            | "nvnBufferBuilderGetMemoryPool"
            | "nvnMemoryPoolGetBufferAddress" => Some(u64_at(&call.read(add(obj, 8)?, 8)?, 0)),
            "nvnMemoryPoolBuilderGetSize"
            | "nvnBufferBuilderGetMemoryOffset"
            | "nvnMemoryPoolGetSize" => Some(u64_at(&call.read(add(obj, 16)?, 8)?, 0)),
            "nvnBufferBuilderGetSize" => Some(u64_at(&call.read(add(obj, 24)?, 8)?, 0)),
            "nvnMemoryPoolBuilderGetFlags" | "nvnMemoryPoolGetFlags" => {
                let offset = if name.contains("Builder") { 24 } else { 4 };
                Some(u64::from(u32_at(&call.read(add(obj, offset)?, 4)?, 0)))
            }

            _ => return Ok(false),
        };
        if let Some(value) = result {
            call.cpu.x[0] = value;
        }
        Ok(true)
    }
}
pub(super) use abi::invoke as invoke_abi;
mod coherency;
mod descriptor;
mod pool;
mod predicate;
mod preparation;
mod raw_words;
mod read_owner {
    //! Only the actual read-proof owner participates in these short acquisitions.
    use super::*;
    use std::sync::{Mutex, MutexGuard, TryLockError};

    pub(super) fn lock<'a, T>(
        owner: &'a Mutex<T>,
        role: &'static str,
    ) -> Result<MutexGuard<'a, T>, BootFault> {
        if !platform::frame_trace::event_enabled("nvn_preparation_owner_wait") {
            return owner
                .lock()
                .map_err(|_| fault(("NVN read owner poisoned", role)));
        }
        match owner.try_lock() {
            Ok(owner) => Ok(owner),
            Err(TryLockError::Poisoned(_)) => Err(fault(("NVN read owner poisoned", role))),
            Err(TryLockError::WouldBlock) => {
                let _span = platform::frame_trace::Span::begin(
                    "nvn_preparation_owner_wait",
                    format_args!("role={role}"),
                );
                owner
                    .lock()
                    .map_err(|_| fault(("NVN read owner poisoned", role)))
            }
        }
    }
}
pub(super) use predicate::{DeviceWords, Operand, Ordered as OrderedPredicate, PredicatePrefix};
pub(in crate::graphics) use preparation::ReadResources;
mod residency;
mod retirement;
pub(in crate::graphics) use retirement::PoolUse;
mod texture;

use super::{
    BootFault, fault,
    native_backend::{Call, GuestDevice},
};

#[derive(Clone, Default)]
pub(in crate::graphics) struct PendingAliasRetires(
    std::sync::Arc<(
        std::sync::atomic::AtomicBool,
        std::sync::Mutex<Vec<std::ops::Range<u64>>>,
    )>,
);

impl PendingAliasRetires {
    pub(super) fn push(&self, range: std::ops::Range<u64>) {
        if range.is_empty() {
            return;
        }
        let mut guard = self.0.1.lock().unwrap_or_else(|e| e.into_inner());
        guard.push(range);
        self.0.0.store(true, std::sync::atomic::Ordering::Release);
    }

    pub(super) fn drain(&self, aliases: &mut residency::Aliases) {
        if !self.0.0.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        let ranges = {
            let mut guard = self.0.1.lock().unwrap_or_else(|e| e.into_inner());
            self.0.0.store(false, std::sync::atomic::Ordering::Release);
            std::mem::take(&mut *guard)
        };
        for range in ranges {
            if aliases.may_have_image(&range) || aliases.replicas_overlap(None, &range) {
                aliases.retire(range);
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Resources {
    pools: pool::Pools,
    space: Option<crate::map::SharedSpace>,
    coherence: coherency::Coherence,
    textures: texture::Textures,
    descriptors: descriptor::Descriptors,
    images: residency::Registry,
    aliases: residency::Aliases,
    pending_alias_retires: PendingAliasRetires,
}

impl Resources {
    #[inline]
    pub(in crate::graphics) fn drain_pending_alias_retires(&mut self) {
        self.pending_alias_retires.drain(&mut self.aliases);
    }

    pub(in crate::graphics) fn descriptor_objects(&self) -> descriptor::DescriptorObjects {
        self.descriptors.objects.clone()
    }

    pub(in crate::graphics) fn descriptors(&self) -> descriptor::Descriptors {
        self.descriptors.clone()
    }
}

/// Submission-time choices plus the original mutable CPU authority owner.
pub(in crate::graphics) struct ReadOwners {
    pools: pool::ReadPools,
    descriptors: std::sync::Arc<descriptor::Book>,
    images: residency::Registry,
    scope: std::sync::Arc<descriptor::Scope>,
}

impl Resources {
    pub(in crate::graphics) fn read_owners(&self) -> Result<ReadOwners, BootFault> {
        let descriptors = self.descriptors.reader()?;
        let scope = descriptors.scope(&self.pools.descriptor_map.stamp())?;
        Ok(ReadOwners {
            pools: self.pools.reader(),
            descriptors,
            images: self.images.clone(),
            scope,
        })
    }
}

pub(in crate::graphics) use coherency::{
    BoundGate, EventValue, FaultCutLoan, IssuePlan, IssuePreparation, NativeRawPage,
    NativeRawPublication, PagePublication, PlanProjection, PreparedIssue, Sample,
};
pub(super) use descriptor::{
    Cached as DescriptorCached, DescriptorIdentity, DescriptorObjects, DescriptorPool,
    DescriptorStamp, DescriptorTexture, DescriptorWitness, Scope as DescriptorScope, TexturePage,
    TexturePageKey, TexturePageSource, lookup_descriptor_pool,
};
pub(in crate::graphics) use descriptor::Descriptors;
pub(super) use pool::EventWord;
pub(in crate::graphics) use pool::{BufferDirectory, BufferObjects, PoolObjects};
pub(in crate::graphics) use raw_words::has_in_flight_direct_cpu_write;
pub(super) use residency::SceneImageKey;
pub(in crate::graphics) use texture::{TextureObjects, UnpackagedTexture};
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
