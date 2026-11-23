//! Disjoint resource leases, returned only by their original physical owners.
use super::{block::Block, memory::Memory, request::Request, stats::Counters};
use crate::{Error, context::Context};
use ash::vk::{self, Handle};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak, atomic::Ordering::Relaxed},
};

// Optimal images never share a VkDeviceMemory with buffers/linear resources.
// Consequently adjacent live leases cannot violate bufferImageGranularity.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Key {
    index: u32,
    optimal: bool,
    class_bytes: u64,
}

struct Page {
    block: Arc<Block>,
    free: BTreeMap<u64, u64>,
    used: u64,
}

impl Page {
    fn new(block: Arc<Block>) -> Self {
        Self {
            free: [(0, block.bytes)].into(),
            block,
            used: 0,
        }
    }

    fn take(&mut self, bytes: u64, alignment: u64) -> Option<u64> {
        let (start, len, at) = self.free.iter().find_map(|(&start, &len)| {
            let at = start.checked_next_multiple_of(alignment)?;
            (at >= start && at - start <= len && bytes <= len - (at - start))
                .then_some((start, len, at))
        })?;
        self.free.remove(&start);
        if at > start {
            self.free.insert(start, at - start);
        }
        if bytes < len - (at - start) {
            self.free.insert(at + bytes, start + len - at - bytes);
        }
        self.used += bytes;
        Some(at)
    }

    fn release(&mut self, mut at: u64, mut bytes: u64) {
        self.used = self
            .used
            .checked_sub(bytes)
            .expect("physical lease returned once");
        if let Some((&before, &len)) = self.free.range(..at).next_back() {
            assert!(before + len <= at, "overlapping physical free range");
            if before + len == at {
                self.free.remove(&before);
                at = before;
                bytes += len;
            }
        }
        if let Some((&after, &len)) = self.free.range(at..).next() {
            assert!(at + bytes <= after, "overlapping physical free range");
            if at + bytes == after {
                self.free.remove(&after);
                bytes += len;
            }
        }
        self.free.insert(at, bytes);
    }
}

#[derive(Default)]
pub(super) struct State {
    pages: BTreeMap<Key, BTreeMap<u64, Page>>,
    idle_bytes: u64,
}

#[derive(Default)]
pub(crate) struct Allocator {
    state: Arc<Mutex<State>>,
    pub(super) stats: Arc<Counters>,
}

impl Allocator {
    // Only entirely idle blocks are cache ownership. Live resources retain
    // their exact blocks independently; idle excess is freed outside the lock.
    const IDLE_BYTES: u64 = 128 << 20;
    const IDLE_PER_CLASS: usize = 4;

    pub(super) fn allocate(
        &self,
        ctx: &Arc<Context>,
        request: Request,
        index: u32,
        site: &'static std::panic::Location<'static>,
    ) -> Result<Memory, Error> {
        let r = request.requirements;
        let heap =
            ctx.heaps.memory_heaps[ctx.heaps.memory_types[index as usize].heap_index as usize];
        // Keep tiny surviving resources from pinning a block sized for large
        // images or uploads. Resource kind and size class remain independent.
        let target: u64 = if r.size <= 64 << 10 {
            1 << 20
        } else if r.size <= 1 << 20 {
            4 << 20
        } else {
            16 << 20
        };
        // Small heaps reduce page size; large individual resources and driver
        // preferred/required allocations retain their exact dedicated backing.
        let mut page_bytes = target.min((heap.size / 256).max(64 << 10)).min(heap.size);
        let key = Key {
            index,
            optimal: !request.buffer_address(),
            class_bytes: page_bytes,
        };
        let pooled = !request.dedicated && r.size <= page_bytes / 4 && r.alignment <= page_bytes;
        if pooled {
            let found = {
                let mut state = self.state.lock().unwrap();
                let found = state.pages.get_mut(&key).and_then(|pages| {
                    pages.values_mut().find_map(|page| {
                        let idle = page.used == 0;
                        let offset = page.take(r.size, r.alignment)?;
                        Some((page.block.clone(), offset, idle))
                    })
                });
                if let Some((block, _, true)) = &found {
                    state.idle_bytes -= block.bytes;
                    self.stats.idle_bytes.store(state.idle_bytes, Relaxed);
                }
                found
            };
            if let Some((block, offset, _)) = found {
                return Ok(Memory::new(
                    block,
                    offset,
                    r.size,
                    Some((Arc::downgrade(&self.state), key)),
                    true,
                ));
            }
            // Occupancy alone does not revoke useful pooling. Only a new
            // reservation consumes budget; existing physical regions above are
            // reusable at any occupancy. Shrink a new block under real pressure.
            let available = if heap.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL) {
                let remaining = || {
                    ctx.renderer
                        .device_memory_budget()
                        .map(|[used, budget]| budget.saturating_sub(used))
                };
                let mut available = remaining();
                if available.is_some_and(|bytes| bytes < page_bytes) {
                    self.trim_idle();
                    available = remaining();
                    let minimum = r.size.saturating_mul(4).max(r.alignment).max(64 << 10);
                    while available.is_some_and(|bytes| bytes < page_bytes)
                        && page_bytes / 2 >= minimum
                    {
                        page_bytes /= 2;
                    }
                }
                available
            } else {
                None
            };
            let fits = available.is_none_or(|bytes| page_bytes <= bytes);
            if fits {
                match Block::new(
                    ctx,
                    page_bytes,
                    index,
                    request.buffer_address(),
                    None,
                    site,
                    &self.stats,
                ) {
                    Ok(block) => {
                        let mut page = Page::new(block.clone());
                        let offset = page
                            .take(r.size, r.alignment)
                            .expect("new physical block covers first lease");
                        self.state
                            .lock()
                            .unwrap()
                            .pages
                            .entry(key)
                            .or_default()
                            .insert(block.raw.as_raw(), page);
                        return Ok(Memory::new(
                            block,
                            offset,
                            r.size,
                            Some((Arc::downgrade(&self.state), key)),
                            false,
                        ));
                    }
                    Err(Error::Vulkan(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)) => {
                        self.trim_idle();
                    }
                    Err(error) => return Err(error),
                }
            } else {
                self.trim_idle();
            }
        }
        let block = Block::new(
            ctx,
            r.size,
            index,
            request.buffer_address(),
            Some(request.resource),
            site,
            &self.stats,
        )?;
        Ok(Memory::new(block, 0, r.size, None, false))
    }

    pub(crate) fn trim_idle(&self) -> bool {
        let retired = {
            let mut state = self.state.lock().unwrap();
            let mut retired = Vec::new();
            for pages in state.pages.values_mut() {
                let idle: Vec<_> = pages
                    .iter()
                    .filter(|(_, page)| page.used == 0)
                    .map(|(&id, _)| id)
                    .collect();
                for id in idle {
                    retired.push(pages.remove(&id).unwrap());
                }
            }
            state.idle_bytes = 0;
            self.stats.idle_bytes.store(0, Relaxed);
            retired
        };
        let trimmed = !retired.is_empty();
        drop(retired);
        trimmed
    }
}

pub(super) fn release(
    owner: &Weak<Mutex<State>>,
    key: Key,
    block: &Arc<Block>,
    at: u64,
    bytes: u64,
) {
    let Some(owner) = owner.upgrade() else {
        return;
    };
    let retired = {
        let mut state = owner.lock().unwrap();
        let keep = state.idle_bytes.saturating_add(block.bytes) <= Allocator::IDLE_BYTES;
        let pages = state
            .pages
            .get_mut(&key)
            .expect("original allocation class");
        let id = block.raw.as_raw();
        let page = pages.get_mut(&id).expect("original physical allocation");
        page.release(at, bytes);
        if page.used != 0 {
            return;
        }
        let other_idle = pages
            .iter()
            .filter(|&(other, page)| *other != id && page.used == 0)
            .count();
        if !keep || other_idle >= Allocator::IDLE_PER_CLASS {
            pages.remove(&id)
        } else {
            state.idle_bytes += block.bytes;
            block.stats.idle_bytes.store(state.idle_bytes, Relaxed);
            None
        }
    };
    drop(retired);
}
