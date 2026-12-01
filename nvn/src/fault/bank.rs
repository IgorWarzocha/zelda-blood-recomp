//! Fixed-address sticky lanes, with source identities retained by snapshots.
use super::{BYTES, ENABLED, MAGIC};
use crate::{Error, allocation::Buffer, context::Context};
use ash::vk;
use std::{
    collections::HashMap,
    ptr::NonNull,
    sync::{Arc, Mutex},
};

const LIVE_CAPACITY: usize = 2048;

pub(crate) struct Bank {
    pub buffer: Arc<Buffer>,
    /// Non-null when `buffer` is backed by coherent ReBAR (DEVICE_LOCAL |
    /// HOST_VISIBLE | HOST_COHERENT) so retirement/host-points read sticky
    /// fault lanes directly without inline GPU copy + double-barrier CBs.
    direct_mapped: Option<NonNull<u32>>,
    selected: Vec<[u8; 32]>,
    all: Option<Mutex<Live>>,
}

// `direct_mapped` points to the persistently mapped coherent memory owned by
// `self.buffer` and is only read after GPU completion + Acquire/lfence.
unsafe impl Send for Bank {}
unsafe impl Sync for Bank {}

#[derive(Default)]
struct Live {
    lanes: HashMap<[u8; 32], usize>,
    keys: Vec<[u8; 32]>,
}

impl Bank {
    pub fn new(ctx: &Arc<Context>) -> Result<Arc<Self>, Error> {
        let selection = std::env::var("ZELDA_NVN_FAULT_SOURCES").unwrap_or_default();
        let mut tokens = selection.split_whitespace().peekable();
        let all = tokens.next_if_eq(&"all").map(|_| Mutex::default());
        let mut keys = Vec::new();
        for hex in tokens {
            if keys.len() == 256 || !hex.is_ascii() || hex.len() != 64 {
                return Err(Error::Invalid(
                    "ZELDA_NVN_FAULT_SOURCES expects optional 'all' then at most 256 full shader SHA-256 keys",
                ));
            }
            let mut key = [0; 32];
            for (i, byte) in key.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)
                    .map_err(|_| Error::Invalid("invalid shader SHA-256 key"))?;
            }
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        let count = 1 + if all.is_some() {
            LIVE_CAPACITY
        } else {
            keys.len()
        };
        let words = [ENABLED, 0, 0, 0, 0, 0, 0, MAGIC];
        let bytes: [u8; BYTES as usize] =
            std::array::from_fn(|i| words[i / 4].to_le_bytes()[i % 4]);
        let buffer = Buffer::upload(ctx, &bytes.repeat(count))?;
        let flags = crate::Pool(buffer.clone()).memory_properties();
        let rebar_flags = vk::MemoryPropertyFlags::DEVICE_LOCAL
            | vk::MemoryPropertyFlags::HOST_VISIBLE
            | vk::MemoryPropertyFlags::HOST_COHERENT;
        let direct_mapped = if flags.contains(rebar_flags) {
            buffer.memory.mapped().ok().map(NonNull::cast::<u32>)
        } else {
            None
        };
        if direct_mapped.is_none() {
            eprintln!(
                "nvn.fault_bank: ReBAR unavailable (flags={flags:?}); falling back to staging fault snapshots",
            );
        }
        Ok(Arc::new(Self {
            buffer,
            direct_mapped,
            selected: keys,
            all,
        }))
    }

    #[inline]
    pub fn direct_mapped(&self) -> Option<NonNull<u32>> {
        self.direct_mapped
    }

    /// Called only while building a real shader packet's root, never during
    /// catalogue preparation. Lane zero remains the shared/camera verdict.
    pub fn lane(&self, key: &[u8; 32]) -> Result<(u64, bool), Error> {
        let (lane, verbose) = match &self.all {
            None => {
                let i = self
                    .selected
                    .iter()
                    .position(|k| k == key)
                    .map_or(0, |i| i + 1);
                (i, i != 0)
            }
            Some(live) => {
                let mut live = live
                    .lock()
                    .map_err(|_| Error::Invalid("shader fault directory poisoned"))?;
                let i = if let Some(&i) = live.lanes.get(key) {
                    i
                } else {
                    if live.keys.len() == LIVE_CAPACITY {
                        return Err(Error::Invalid(
                            "ZELDA_NVN_FAULT_SOURCES=all exhausted 2048 actual shader source lanes",
                        ));
                    }
                    live.keys.push(*key);
                    let i = live.keys.len();
                    live.lanes.insert(*key, i);
                    i
                };
                (i, self.traced(key))
            }
        };
        Ok((self.buffer.address + lane as u64 * BYTES, verbose))
    }

    pub fn tracing(&self) -> bool {
        !self.selected.is_empty()
    }

    pub fn traced(&self, key: &[u8; 32]) -> bool {
        self.selected.contains(key)
    }

    /// Immutable lanes never move or get recycled. Snapshot copies may include
    /// padding for the size class but the verdict examines only the used prefix.
    pub fn snapshot_shape(&self) -> Result<(usize, u64), Error> {
        let (lanes, capacity) = match &self.all {
            None => (self.selected.len() + 1, self.selected.len() + 1),
            Some(live) => {
                let lanes = live
                    .lock()
                    .map_err(|_| Error::Invalid("shader fault directory poisoned"))?
                    .keys
                    .len()
                    + 1;
                (lanes, lanes.next_power_of_two().min(LIVE_CAPACITY + 1))
            }
        };
        Ok((lanes, capacity as u64 * BYTES))
    }

    pub fn key(&self, lane: usize) -> Option<[u8; 32]> {
        let index = lane.checked_sub(1)?;
        match &self.all {
            None => self.selected.get(index).copied(),
            Some(live) => live.lock().ok()?.keys.get(index).copied(),
        }
    }
}
