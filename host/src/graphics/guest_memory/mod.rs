//! Guest builder bytes are copyable; live allocations and incarnations are not.
mod abi {
    //! CPU-resident SDK object fields are guest memory, not mutable GPU state.
    use super::*;

    /// Compile-time classified `Owner::ResourceAbi` operation, avoiding runtime
    /// string dispatch on hot `nvnBufferBuilder*` / `nvnTextureView*` /
    /// `nvnMemoryPoolBuilder*` / `nvnMemoryPoolGet*` calls.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(in crate::graphics) enum ResourceAbiOp {
        BufferBuilderSetDefaults,
        BufferBuilderSetDevice,
        BufferBuilderSetStorage,
        BufferBuilderGetDevice,
        BufferBuilderGetMemoryPool,
        BufferBuilderGetMemoryOffset,
        BufferBuilderGetSize,
        MemoryPoolBuilderSetDefaults,
        MemoryPoolBuilderSetDevice,
        MemoryPoolBuilderSetFlags,
        MemoryPoolBuilderSetStorage,
        MemoryPoolBuilderGetDevice,
        MemoryPoolBuilderGetMemory,
        MemoryPoolBuilderGetSize,
        MemoryPoolBuilderGetFlags,
        MemoryPoolGetBufferAddress,
        MemoryPoolGetSize,
        MemoryPoolGetFlags,
        TextureViewSetDefaults,
        TextureViewSetLevels,
        TextureViewSetLayers,
        TextureViewSetFormat,
        TextureViewSetTarget,
        TextureViewSetSwizzle,
        TextureViewSetDepthStencilMode,
        TextureViewCompare,
        TextureViewGetLevels,
        TextureViewGetLayers,
        TextureViewGetFormat,
        TextureViewGetTarget,
        TextureViewGetSwizzle,
        TextureViewOther,
        TextureBuilder,
        Unknown,
    }

    pub(in crate::graphics) const fn classify(name: &str) -> ResourceAbiOp {
        use ResourceAbiOp as O;
        let bytes = name.as_bytes();
        match bytes {
            b"nvnBufferBuilderSetDefaults" => O::BufferBuilderSetDefaults,
            b"nvnBufferBuilderSetDevice" => O::BufferBuilderSetDevice,
            b"nvnBufferBuilderSetStorage" => O::BufferBuilderSetStorage,
            b"nvnBufferBuilderGetDevice" => O::BufferBuilderGetDevice,
            b"nvnBufferBuilderGetMemoryPool" => O::BufferBuilderGetMemoryPool,
            b"nvnBufferBuilderGetMemoryOffset" => O::BufferBuilderGetMemoryOffset,
            b"nvnBufferBuilderGetSize" => O::BufferBuilderGetSize,
            b"nvnMemoryPoolBuilderSetDefaults" => O::MemoryPoolBuilderSetDefaults,
            b"nvnMemoryPoolBuilderSetDevice" => O::MemoryPoolBuilderSetDevice,
            b"nvnMemoryPoolBuilderSetFlags" => O::MemoryPoolBuilderSetFlags,
            b"nvnMemoryPoolBuilderSetStorage" => O::MemoryPoolBuilderSetStorage,
            b"nvnMemoryPoolBuilderGetDevice" => O::MemoryPoolBuilderGetDevice,
            b"nvnMemoryPoolBuilderGetMemory" => O::MemoryPoolBuilderGetMemory,
            b"nvnMemoryPoolBuilderGetSize" => O::MemoryPoolBuilderGetSize,
            b"nvnMemoryPoolBuilderGetFlags" => O::MemoryPoolBuilderGetFlags,
            b"nvnMemoryPoolGetBufferAddress" => O::MemoryPoolGetBufferAddress,
            b"nvnMemoryPoolGetSize" => O::MemoryPoolGetSize,
            b"nvnMemoryPoolGetFlags" => O::MemoryPoolGetFlags,
            b"nvnTextureViewSetDefaults" => O::TextureViewSetDefaults,
            b"nvnTextureViewSetLevels" => O::TextureViewSetLevels,
            b"nvnTextureViewSetLayers" => O::TextureViewSetLayers,
            b"nvnTextureViewSetFormat" => O::TextureViewSetFormat,
            b"nvnTextureViewSetTarget" => O::TextureViewSetTarget,
            b"nvnTextureViewSetSwizzle" => O::TextureViewSetSwizzle,
            b"nvnTextureViewSetDepthStencilMode" => O::TextureViewSetDepthStencilMode,
            b"nvnTextureViewCompare" => O::TextureViewCompare,
            b"nvnTextureViewGetLevels" => O::TextureViewGetLevels,
            b"nvnTextureViewGetLayers" => O::TextureViewGetLayers,
            b"nvnTextureViewGetFormat" => O::TextureViewGetFormat,
            b"nvnTextureViewGetTarget" => O::TextureViewGetTarget,
            b"nvnTextureViewGetSwizzle" => O::TextureViewGetSwizzle,
            _ => {
                if bytes_starts_with(bytes, b"nvnTextureView") {
                    O::TextureViewOther
                } else if bytes_starts_with(bytes, b"nvnTextureBuilder") {
                    O::TextureBuilder
                } else {
                    O::Unknown
                }
            }
        }
    }

    const fn bytes_starts_with(bytes: &[u8], prefix: &[u8]) -> bool {
        if prefix.len() > bytes.len() {
            return false;
        }
        let mut i = 0;
        while i < prefix.len() {
            if bytes[i] != prefix[i] {
                return false;
            }
            i += 1;
        }
        true
    }

    #[inline]
    fn read_view_bytes(call: &Call<'_>, address: u64) -> Result<[u8; 16], BootFault> {
        if address == 0 {
            Ok([0; 16])
        } else {
            Ok(texture::view::View::from_bytes(call.read_array::<16>(address)?).0)
        }
    }

    #[inline]
    pub(in crate::graphics) fn invoke_op(
        call: &mut Call<'_>,
        op: ResourceAbiOp,
        name: &str,
    ) -> Result<bool, BootFault> {
        use ResourceAbiOp as O;
        let x = call.cpu.x;
        let obj = x[0];
        match op {
            O::BufferBuilderSetDefaults | O::MemoryPoolBuilderSetDefaults => {
                call.write(obj, &[0; 32])?;
                Ok(true)
            }
            O::BufferBuilderSetDevice | O::MemoryPoolBuilderSetDevice => {
                call.write(obj, &x[1].to_le_bytes())?;
                Ok(true)
            }
            O::MemoryPoolBuilderSetFlags => {
                call.write(add(obj, 24)?, &(x[1] as u32).to_le_bytes())?;
                Ok(true)
            }
            O::BufferBuilderSetStorage => {
                let mut bytes = [0u8; 24];
                put64(&mut bytes, 0, x[1]);
                put64(&mut bytes, 8, x[2]);
                put64(&mut bytes, 16, x[3]);
                call.write(add(obj, 8)?, &bytes)?;
                Ok(true)
            }
            O::MemoryPoolBuilderSetStorage => {
                let mut bytes = [0u8; 16];
                put64(&mut bytes, 0, x[1]);
                put64(&mut bytes, 8, x[2]);
                call.write(add(obj, 8)?, &bytes)?;
                Ok(true)
            }
            O::BufferBuilderGetDevice | O::MemoryPoolBuilderGetDevice => {
                call.cpu.x[0] = u64::from_le_bytes(call.read_array::<8>(obj)?);
                Ok(true)
            }
            O::MemoryPoolBuilderGetMemory
            | O::BufferBuilderGetMemoryPool
            | O::MemoryPoolGetBufferAddress => {
                call.cpu.x[0] = u64::from_le_bytes(call.read_array::<8>(add(obj, 8)?)?);
                Ok(true)
            }
            O::MemoryPoolBuilderGetSize
            | O::BufferBuilderGetMemoryOffset
            | O::MemoryPoolGetSize => {
                call.cpu.x[0] = u64::from_le_bytes(call.read_array::<8>(add(obj, 16)?)?);
                Ok(true)
            }
            O::BufferBuilderGetSize => {
                call.cpu.x[0] = u64::from_le_bytes(call.read_array::<8>(add(obj, 24)?)?);
                Ok(true)
            }
            O::MemoryPoolBuilderGetFlags => {
                call.cpu.x[0] = u64::from(u32::from_le_bytes(call.read_array::<4>(add(obj, 24)?)?));
                Ok(true)
            }
            O::MemoryPoolGetFlags => {
                call.cpu.x[0] = u64::from(u32::from_le_bytes(call.read_array::<4>(add(obj, 4)?)?));
                Ok(true)
            }
            O::TextureViewSetDefaults => {
                call.write(obj, &[0; 16])?;
                Ok(true)
            }
            O::TextureViewSetLevels => {
                if x[1] > u8::MAX.into() || x[2] > u8::MAX.into() {
                    return Err(unsupported(name, "view operation or argument"));
                }
                let mut b = read_view_bytes(call, obj)?;
                b[0] |= 1;
                b[1] = x[1] as u8;
                b[2] = x[2] as u8;
                call.write(obj, &b)?;
                Ok(true)
            }
            O::TextureViewSetLayers => {
                if x[1] > u16::MAX.into() || x[2] > u16::MAX.into() {
                    return Err(unsupported(name, "view operation or argument"));
                }
                let mut b = read_view_bytes(call, obj)?;
                b[0] |= 2;
                b[4..6].copy_from_slice(&(x[1] as u16).to_le_bytes());
                b[6..8].copy_from_slice(&(x[2] as u16).to_le_bytes());
                call.write(obj, &b)?;
                Ok(true)
            }
            O::TextureViewSetFormat => {
                if x[1] > u16::MAX.into() {
                    return Err(unsupported(name, "view operation or argument"));
                }
                let mut b = read_view_bytes(call, obj)?;
                b[0] |= 4;
                b[8..10].copy_from_slice(&(x[1] as u16).to_le_bytes());
                call.write(obj, &b)?;
                Ok(true)
            }
            O::TextureViewSetTarget => {
                if x[1] > 10 {
                    return Err(unsupported(name, "view operation or argument"));
                }
                let mut b = read_view_bytes(call, obj)?;
                b[0] |= 8;
                b[3] = x[1] as u8;
                call.write(obj, &b)?;
                Ok(true)
            }
            O::TextureViewSetSwizzle => {
                let mut selectors = [0u8; 4];
                for (byte, &reg) in selectors.iter_mut().zip(&x[1..5]) {
                    if reg > 5 {
                        return Err(fault(("NVN texture swizzle selector", reg)));
                    }
                    *byte = reg as u8;
                }
                let mut b = read_view_bytes(call, obj)?;
                b[0] |= 16;
                b[10..14].copy_from_slice(&selectors);
                call.write(obj, &b)?;
                Ok(true)
            }
            O::TextureViewSetDepthStencilMode => {
                if x[1] >= 2 {
                    return Err(unsupported(name, "view operation or argument"));
                }
                let mut b = read_view_bytes(call, obj)?;
                b[0] = (b[0] & 63) | 32 | ((x[1] as u8) << 6);
                call.write(obj, &b)?;
                Ok(true)
            }
            O::TextureViewCompare => {
                let a = read_view_bytes(call, obj)?;
                let b = read_view_bytes(call, x[1])?;
                call.cpu.x[0] = u64::from(a == b);
                Ok(true)
            }
            O::TextureViewGetLevels => {
                let b = read_view_bytes(call, obj)?;
                if b[0] & 1 == 0 {
                    call.cpu.x[0] = 0;
                    return Ok(true);
                }
                call.write(x[1], &u32::from(b[1]).to_le_bytes())?;
                call.write(x[2], &u32::from(b[2]).to_le_bytes())?;
                call.cpu.x[0] = 1;
                Ok(true)
            }
            O::TextureViewGetLayers => {
                let b = read_view_bytes(call, obj)?;
                if b[0] & 2 == 0 {
                    call.cpu.x[0] = 0;
                    return Ok(true);
                }
                call.write(x[1], &u32::from(u16_at(&b, 4)).to_le_bytes())?;
                call.write(x[2], &u32::from(u16_at(&b, 6)).to_le_bytes())?;
                call.cpu.x[0] = 1;
                Ok(true)
            }
            O::TextureViewGetFormat => {
                let b = read_view_bytes(call, obj)?;
                if b[0] & 4 == 0 {
                    call.cpu.x[0] = 0;
                    return Ok(true);
                }
                call.write(x[1], &u32::from(u16_at(&b, 8)).to_le_bytes())?;
                call.cpu.x[0] = 1;
                Ok(true)
            }
            O::TextureViewGetTarget => {
                let b = read_view_bytes(call, obj)?;
                if b[0] & 8 == 0 {
                    call.cpu.x[0] = 0;
                    return Ok(true);
                }
                call.write(x[1], &u32::from(b[3]).to_le_bytes())?;
                call.cpu.x[0] = 1;
                Ok(true)
            }
            O::TextureViewGetSwizzle => {
                let b = read_view_bytes(call, obj)?;
                if b[0] & 16 == 0 {
                    call.cpu.x[0] = 0;
                    return Ok(true);
                }
                for (idx, &address) in x[1..5].iter().enumerate() {
                    call.write(address, &u32::from(b[10 + idx]).to_le_bytes())?;
                }
                call.cpu.x[0] = 1;
                Ok(true)
            }
            O::TextureViewOther => {
                if let Some(op) = name.strip_prefix("nvnTextureView") {
                    texture::view::sdk(call, op)?;
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
            O::TextureBuilder => {
                if let Some(op) = name.strip_prefix("nvnTextureBuilder") {
                    texture::builder::sdk(call, op)?;
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
            O::Unknown => Ok(false),
        }
    }
}

/// Compile-time classified `Owner::BufferObject` operation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::graphics) enum BufferOp {
    Initialize,
    Finalize,
    GetAddress,
    Map,
    GetSize,
    GetMemoryPool,
    GetMemoryOffset,
    GetDebugID,
    SetDebugLabel,
}

impl BufferOp {
    pub(in crate::graphics) const fn named(name: &str) -> Option<Self> {
        match name.as_bytes() {
            b"nvnBufferInitialize" => Some(Self::Initialize),
            b"nvnBufferFinalize" => Some(Self::Finalize),
            b"nvnBufferGetAddress" => Some(Self::GetAddress),
            b"nvnBufferMap" => Some(Self::Map),
            b"nvnBufferGetSize" => Some(Self::GetSize),
            b"nvnBufferGetMemoryPool" => Some(Self::GetMemoryPool),
            b"nvnBufferGetMemoryOffset" => Some(Self::GetMemoryOffset),
            b"nvnBufferGetDebugID" => Some(Self::GetDebugID),
            b"nvnBufferSetDebugLabel" => Some(Self::SetDebugLabel),
            _ => None,
        }
    }
}

pub(super) use abi::{ResourceAbiOp, classify as classify_abi, invoke_op as invoke_abi_op};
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

#[derive(Default)]
pub(super) struct Resources {
    pools: pool::Pools,
    space: Option<crate::map::SharedSpace>,
    coherence: coherency::Coherence,
    textures: texture::Textures,
    descriptors: descriptor::Descriptors,
    images: residency::Registry,
    aliases: residency::Aliases,
    pending_direct_flushes: coherency::PendingDirectFlushes,
}

impl Resources {
    pub(in crate::graphics) fn drain_pending_alias_retires(&mut self) {
        self.pending_direct_flushes
            .drain(&self.coherence.authority, &mut self.aliases);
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
pub(in crate::graphics) use descriptor::Descriptors;
pub(super) use descriptor::{
    Cached as DescriptorCached, DescriptorIdentity, DescriptorObjects, DescriptorPool,
    DescriptorStamp, DescriptorTexture, DescriptorWitness, Scope as DescriptorScope, TexturePage,
    TexturePageKey, TexturePageSource, lookup_descriptor_pool,
};
pub(super) use pool::EventWord;
pub(in crate::graphics) use pool::{BufferDirectory, BufferObjects, PoolObjects};
pub(in crate::graphics) use raw_words::has_in_flight_direct_cpu_write;
pub(super) use residency::SceneImageKey;
pub(super) use texture::{
    ClearRegion, PreparedTextureView, TextureBinding, TextureUsage, encode_tic_meta,
};
pub(in crate::graphics) use texture::{TextureObjects, UnpackagedTexture};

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
