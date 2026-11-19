//! Immutable native C1 data stays resident independently of per-command roots.
use super::*;
use std::collections::HashMap;

const BUDGET: u64 = 128 * 1024 * 1024;
const ENTRIES: usize = 8192;

struct Entry {
    buffer: u64,
    bytes: u64,
    used: u64,
}

#[derive(Default)]
pub(in crate::native::replay) struct Constants {
    entries: HashMap<[u8; 32], Entry>,
    bytes: u64,
    clock: u64,
}

impl Constants {
    fn get(&mut self, identity: &[u8; 32]) -> Option<(u64, u64, u64)> {
        let entry = self.entries.get_mut(identity)?;
        self.clock = self.clock.saturating_add(1);
        entry.used = self.clock;
        Some((entry.buffer, 0, entry.bytes))
    }

    fn insert(&mut self, identity: [u8; 32], buffer: u64, bytes: u64, retired: &mut Vec<u64>) {
        self.clock = self.clock.saturating_add(1);
        self.entries.insert(
            identity,
            Entry {
                buffer,
                bytes,
                used: self.clock,
            },
        );
        self.bytes += bytes;
        while self.entries.len() > ENTRIES || self.bytes > BUDGET {
            let Some(key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| *key)
            else {
                break;
            };
            let entry = self.entries.remove(&key).unwrap();
            self.bytes -= entry.bytes;
            // An earlier stage of this same command can still name the evicted
            // buffer before dispatch has declared its use. Retire after the
            // whole command, then Vulkan retains actual physical completion.
            retired.push(entry.buffer);
        }
    }
}

impl Executor {
    pub(super) fn native_constants(
        &mut self,
        source: &n::Source,
        info: n::ProgramInfo,
        transients: &mut Vec<u64>,
    ) -> Result<Option<(u64, u64, u64)>, Error> {
        if info.constants_bytes == 0 {
            return Ok(None);
        }
        let identity = source.identity();
        if let Some(binding) = self.native_constants.get(&identity) {
            return Ok(Some(binding));
        }
        let lo = info.constants_offset as usize;
        let hi = lo
            .checked_add(info.constants_bytes as usize)
            .ok_or(Error::Argument)?;
        let data = source.code().get(lo..hi).ok_or(Error::Argument)?;
        let buffer = self.id()?;
        self.gpu
            .create_snapshot_buffer(buffer, data)
            .map_err(Error::Renderer)?;
        self.native_constants
            .insert(identity, buffer, data.len() as u64, transients);
        Ok(Some((buffer, 0, data.len() as u64)))
    }
}
