//! The immutable guest-handle map is independent of physical image views.
use super::*;
use std::collections::VecDeque;

pub(super) enum Block {
    Wide { rows: Arc<PackedRows>, binding: u32 },
    Inline(Vec<u8>),
}

impl Block {
    fn len(&self) -> usize {
        match self {
            Self::Wide { rows, .. } => rows.len(),
            Self::Inline(bytes) => bytes.len(),
        }
    }

    fn append(&self, out: &mut Vec<u8>) {
        match self {
            Self::Wide { rows, binding } => out.extend_from_slice(&rows.bytes(*binding)),
            Self::Inline(bytes) => out.extend_from_slice(bytes),
        }
    }
}

impl PartialEq for Block {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Wide {
                    rows: a,
                    binding: x,
                },
                Self::Wide {
                    rows: b,
                    binding: y,
                },
            ) => x == y && Arc::ptr_eq(a, b),
            (Self::Inline(a), Self::Inline(b)) => a == b,
            _ => false,
        }
    }
}

#[derive(PartialEq)]
pub(in crate::graphics::guest_shaders) struct DirectoryMap {
    blocks: Vec<Block>,
    bytes: usize,
}

impl DirectoryMap {
    pub(super) fn new(blocks: Vec<Block>) -> Self {
        Self {
            bytes: blocks.iter().map(Block::len).sum(),
            blocks,
        }
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.bytes);
        for block in &self.blocks {
            block.append(&mut bytes);
        }
        bytes
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct Directories {
    maps: VecDeque<(DirectoryMap, nvn::PhysicalSlice)>,
    retained: usize,
    reused: u64,
    uploaded_bytes: u64,
}

impl Directories {
    pub fn upload(
        &mut self,
        map: DirectoryMap,
        device: &nvn::Preparation,
    ) -> Result<Option<nvn::PhysicalSlice>, BootFault> {
        const RETAINED_BYTES: usize = 8 * 1024 * 1024;
        const MIN_BYTES: usize = 16 * 1024;

        if map.bytes == 0 {
            return Ok(None);
        }
        if let Some(index) = self.maps.iter().position(|(old, _)| *old == map) {
            let entry = self.maps.remove(index).unwrap();
            let hit = entry.1.clone();
            self.maps.push_front(entry);
            self.reused += 1;
            return Ok(Some(hit));
        }
        let slice = device.retained_constant(&map.bytes()).map_err(fault)?;
        self.uploaded_bytes += map.bytes as u64;
        let charge = map.bytes.max(MIN_BYTES);
        if charge <= RETAINED_BYTES {
            while self.retained > RETAINED_BYTES - charge {
                let (old, _) = self.maps.pop_back().unwrap();
                self.retained -= old.bytes.max(MIN_BYTES);
            }
            self.retained += charge;
            self.maps.push_front((map, slice.clone()));
        }
        Ok(Some(slice))
    }

    pub fn totals(&self) -> (u64, u64) {
        (self.reused, self.uploaded_bytes)
    }
}
