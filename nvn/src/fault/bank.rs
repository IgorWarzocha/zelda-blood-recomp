//! Fixed-address sticky lanes, with source identities retained by snapshots.
use super::{BYTES, ENABLED, MAGIC};
use crate::{Error, allocation::Buffer, context::Context};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

const LIVE_CAPACITY: usize = 2048;

pub(crate) struct Bank {
    pub buffer: Arc<Buffer>,
    attribution: Attribution,
}

enum Attribution {
    Selected(Vec<[u8; 32]>),
    All(Mutex<Live>),
}

#[derive(Default)]
struct Live {
    lanes: HashMap<[u8; 32], usize>,
    keys: Vec<[u8; 32]>,
}

impl Bank {
    pub fn new(ctx: &Arc<Context>) -> Result<Arc<Self>, Error> {
        let selection = std::env::var("ZELDA_NVN_FAULT_SOURCES").unwrap_or_default();
        let attribution = if selection.trim() == "all" {
            Attribution::All(Mutex::default())
        } else {
            let mut keys = Vec::new();
            for hex in selection.split_whitespace() {
                if keys.len() == 256 || !hex.is_ascii() || hex.len() != 64 {
                    return Err(Error::Invalid(
                        "ZELDA_NVN_FAULT_SOURCES expects all or at most 256 full shader SHA-256 keys",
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
            Attribution::Selected(keys)
        };
        let count = 1 + match &attribution {
            Attribution::Selected(keys) => keys.len(),
            Attribution::All(_) => LIVE_CAPACITY,
        };
        let words = [ENABLED, 0, 0, 0, 0, 0, 0, MAGIC];
        let bytes: [u8; BYTES as usize] =
            std::array::from_fn(|i| words[i / 4].to_le_bytes()[i % 4]);
        Ok(Arc::new(Self {
            buffer: Buffer::upload(ctx, &bytes.repeat(count))?,
            attribution,
        }))
    }

    /// Called only while building a real shader packet's root, never during
    /// catalogue preparation. Lane zero remains the shared/camera verdict.
    pub fn lane(&self, key: &[u8; 32]) -> Result<(u64, bool), Error> {
        let (lane, verbose) = match &self.attribution {
            Attribution::Selected(keys) => {
                let i = keys.iter().position(|k| k == key).map_or(0, |i| i + 1);
                (i, i != 0)
            }
            Attribution::All(live) => {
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
                (i, false)
            }
        };
        Ok((self.buffer.address + lane as u64 * BYTES, verbose))
    }

    /// Immutable lanes never move or get recycled. Snapshot copies may include
    /// padding for the size class but the verdict examines only the used prefix.
    pub fn snapshot_shape(&self) -> Result<(usize, u64), Error> {
        let (lanes, capacity) = match &self.attribution {
            Attribution::Selected(keys) => (keys.len() + 1, keys.len() + 1),
            Attribution::All(live) => {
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
        match &self.attribution {
            Attribution::Selected(keys) => keys.get(index).copied(),
            Attribution::All(live) => live.lock().ok()?.keys.get(index).copied(),
        }
    }
}
