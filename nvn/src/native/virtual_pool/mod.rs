//! NVN storage identities and GPU-only addresses, never host pointers.
//!
//! Physical storage is independent of the builder's guest reservation, matching
//! `runtime/vk_memory.c::alloc_physical`. Virtual pages name that storage, not a
//! copy. The executor must retire work before replacing mappings or finalizing,
//! and key Vulkan allocations by backing serial, not virtual pool identity.
mod access;
mod aliases;
mod lease;
pub(in crate::native) use lease::{
    BackingLease, PublishPage, PublishPlan, PublishRenewal, PublishedSource, merge_gpu_bytes,
    verify_gpu_bytes,
};
mod api;
mod extents;
mod gpu_runs;
mod mapping;
pub(in crate::native) use mapping::{RangeCursor, ResolvedRange};
mod physical;
pub(in crate::native) use physical::{CanonicalWitness, Physical};
mod storage;
mod values;
pub(in crate::native) use values::{invoke as invoke_cpu, operand as cpu_operand};

use super::{Error, fast_map::FastMap};
use std::collections::BTreeMap;
use std::sync::Mutex;

const PAGE: u64 = 65536;
const GPU_BASE: u64 = 0x80_0000_0000;
const GPU_SIZE: u64 = 64 << 30;
const CPU_NO_ACCESS: u32 = 1;
const GPU_NO_ACCESS: u32 = 0x8;
const PHYSICAL: u32 = 0x100;
const VIRTUAL: u32 = 0x200;

#[derive(Clone, Copy, Debug)]
pub(in crate::native) struct PoolInfo {
    /// Unique allocation lifetime, including reuse of the guest object address.
    pub serial: u64,
    /// Changes on remap and on physical backing retirement.
    pub generation: u64,
    pub base: u64,
    pub size: u64,
    pub flags: u32,
    pub cpu_base: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::native) struct Span {
    /// Physical/imported backing lifetime, shared by every virtual alias.
    pub serial: u64,
    pub pool: u64,
    pub offset: u64,
    pub size: u64,
    pub storage_size: u64,
    /// None is device storage, never a guest pointer at the GPU address.
    pub cpu_address: Option<u64>,
}

enum Storage {
    Guest(u64),
    Physical(std::sync::Arc<Mutex<Physical>>),
    Virtual(extents::Extents),
}

struct Pool {
    info: PoolInfo,
    storage: Storage,
}

struct AddressRange {
    base: u64,
    end: u64,
    object: u64,
    // Maximum end through this entry, including earlier enclosing ranges.
    prefix_end: u64,
}

#[derive(Default)]
pub(in crate::native) struct Pools {
    entries: FastMap<u64, Pool>,
    gpu_runs: gpu_runs::Runs,
    cpu_ranges: Vec<AddressRange>,
    imported: std::sync::Arc<[PoolInfo]>,
    imported_cpu_ranges: std::sync::Arc<[(u64, u64)]>,
    serial_objects: FastMap<u64, u64>,
    serial: u64,
    generation: u64,
    mapping_changes: super::range_versions::Versions,
    mapping_readers: Mutex<super::source_receipt::Subscribers>,
}

impl Pools {
    pub(in crate::native) fn subscribe_mappings(
        &self,
        receipt: &super::source_receipt::Receipt,
    ) -> Result<(), Error> {
        self.mapping_readers
            .lock()
            .map_err(|_| Error::Argument)?
            .subscribe(0, 1, receipt);
        Ok(())
    }
    fn invalidate_mapping_readers(&mut self) {
        self.mapping_readers
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }
    /// Every install, retirement and virtual-page mutation advances this under
    /// the catalog write lock. Byte writes do not change mapping identity.
    pub(in crate::native) fn mapping_generation(&self) -> u64 {
        self.generation
    }
    pub(in crate::native) fn storage_serial_live(&self, serial: u64) -> bool {
        self.serial_objects
            .get(&serial)
            .and_then(|object| self.entries.get(object))
            .is_some_and(|pool| !matches!(pool.storage, Storage::Virtual(_)))
    }
    pub(in crate::native) fn mapping_version(&self, ranges: &[(u64, u64)]) -> Result<u64, Error> {
        ranges.iter().try_fold(0, |version, &(address, size)| {
            self.mapping_changes
                .version(address, size)
                .map(|current| version.max(current))
        })
    }
}

fn bounds(offset: u64, size: u64, limit: u64) -> Result<(), Error> {
    if offset.checked_add(size).is_none_or(|end| end > limit) {
        return Err(Error::Argument);
    }
    Ok(())
}

fn missing(address: u64, size: u64) -> Error {
    Error::Memory {
        address,
        size: usize::try_from(size).unwrap_or(usize::MAX),
    }
}
