//! Declared buffer owners and root-table state for page-table-backed shaders.
use super::*;
use crate::graphics::guest_shaders::banks::BufferOwners;
use std::sync::OnceLock;

const ACCESS: u32 = n::ACCESS_READ | n::ACCESS_WRITE;

/// Inline capture buffer: every NVN uniform plus storage slot fits without
/// spilling, so a capture that matches the retained windows allocates nothing.
pub(super) type WindowBuf = smallvec::SmallVec<[Window; 40]>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Window {
    pub range: Range,
    pub access: u32,
    /// Storage buffer slot index `0..16`, or `u8::MAX` for non-SSBO / higher slots.
    pub ssbo_slot: u8,
}

enum Bound {
    Uniform(usize, u32),
    Storage(usize, u32),
}

pub(in crate::graphics::guest_shaders) fn empty_windows() -> Arc<[Window]> {
    static EMPTY: OnceLock<Arc<[Window]>> = OnceLock::new();
    EMPTY.get_or_init(|| Arc::from([])).clone()
}

pub(in crate::graphics::guest_shaders) struct AccessProgram {
    bounds: Box<[Bound]>,
    mask: u64,
}

impl AccessProgram {
    pub fn new(analysis: &n::Analysis) -> Self {
        let access = analysis.global_access & ACCESS;
        let bounds: Box<[_]> = (0..usize::from(analysis.program.driver.uniform_buffers))
            .filter(|_| access & n::ACCESS_READ != 0)
            .map(|i| Bound::Uniform(i, n::ACCESS_READ))
            .chain(
                (0..usize::from(analysis.program.driver.storage_buffers))
                    .filter(|_| access != 0)
                    .map(|i| Bound::Storage(i, access)),
            )
            .collect();
        let mask = bounds.iter().fold(0, |mask, bound| {
            mask | match *bound {
                Bound::Uniform(i, _) => BufferOwners::uniform_bit(i),
                Bound::Storage(i, _) => BufferOwners::storage_bit(i),
            }
        });
        Self { bounds, mask }
    }

    pub fn owner_mask(&self) -> u64 {
        self.mask
    }

    /// Capture the declared windows into `windows` without allocating; the
    /// caller retains a shared slice only when the captured windows change.
    pub fn capture_windows(&self, owners: &BufferOwners<'_>, windows: &mut WindowBuf) {
        windows.clear();
        for bound in &self.bounds {
            let (range, access, ssbo_slot) = match *bound {
                Bound::Uniform(i, access) => (owners.uniform(i), access, u8::MAX),
                Bound::Storage(i, access) => {
                    let slot = if i < 16 { i as u8 } else { u8::MAX };
                    (owners.storage(i), access, slot)
                }
            };
            if access != 0 && range.address != 0 && range.size != 0 {
                windows.push(Window {
                    range,
                    access,
                    ssbo_slot,
                });
            }
        }
    }
}

pub(super) fn state(
    constants: [n::ConstantBank; n::CBUF_COUNT],
    memory: (u64, u32),
    image: (u64, u32),
    query_address: u64,
    fault_address: u64,
    driver: super::stages::RootWords,
) -> n::RootState {
    n::RootState {
        flags: driver.flags,
        constants,
        memory_address: memory.0,
        memory_count: memory.1,
        image_address: image.0,
        image_count: image.1,
        fault_address,
        alpha_reference: driver.alpha_reference,
        first_mesh_group: driver.first_mesh_group,
        hint_address: 0,
        hint_count: 0,
        query_address,
        image_pool_base: driver.image_pool_base,
        image_pool_count: driver.image_pool_count,
        sampler_pool_base: driver.sampler_pool_base,
        sampler_pool_count: driver.sampler_pool_count,
        tic_meta: driver.tic_meta,
        tsc_policy: driver.tsc_policy,
    }
}

pub(super) fn words(words: impl IntoIterator<Item = u32>) -> Vec<u8> {
    words.into_iter().flat_map(u32::to_le_bytes).collect()
}
