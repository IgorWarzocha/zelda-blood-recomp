//! The immutable guest-handle map is independent of physical image views.
use super::*;
use std::collections::VecDeque;
mod resident;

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
    groups: Vec<(u32, u32)>,
}

impl DirectoryMap {
    pub(super) fn new(blocks: Vec<Block>, groups: Vec<(u32, u32)>) -> Self {
        Self {
            bytes: groups.len() * 16 + blocks.iter().map(Block::len).sum::<usize>(),
            blocks,
            groups,
        }
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.bytes);
        // Only a legacy/private consumer needs binding-dependent flat headers.
        // The producer checked this sum before constructing the immutable map.
        let mut first = self.groups.len() as u32;
        let total = self.groups.iter().fold(first, |n, (_, count)| n + count);
        for &(binding, count) in &self.groups {
            let end = first + count;
            bytes.extend(
                n::ImageMapGroup {
                    binding,
                    first,
                    end,
                    total,
                }
                .words()
                .into_iter()
                .flat_map(u32::to_le_bytes),
            );
            first = end;
        }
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
    rows: resident::Rows,
    segmented_headers: u64,
    segmented_header_bytes: u64,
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
        if let Some(index) = self
            .maps
            .iter()
            .position(|(old, slice)| *old == map && device.owns_physical(slice))
        {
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

    pub fn upload_segmented(
        &mut self,
        map: &DirectoryMap,
        device: &nvn::Preparation,
    ) -> Result<Option<(nvn::PhysicalSlice, Vec<nvn::PhysicalSlice>)>, BootFault> {
        if map.groups.is_empty() || map.blocks.len() != map.groups.len() {
            return Ok(None);
        }
        // Unsupported shapes keep the original flat consumer before any new
        // row upload. Only exact immutable rows can receive a resident header.
        if map
            .groups
            .iter()
            .zip(&map.blocks)
            .any(|(&(binding, count), block)| {
                count == 0
                    || block.len() != count as usize * 16
                    || matches!(block, Block::Wide { binding: old, .. } if *old != binding)
            })
        {
            return Ok(None);
        }
        let mut words = Vec::with_capacity((map.groups.len() + 1) * 16);
        words.extend(
            n::ImageMapSlice::prefix(map.groups.len() as u32)
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        let mut slices = Vec::with_capacity(map.groups.len());
        for (&(binding, count), block) in map.groups.iter().zip(&map.blocks) {
            let (slice, uploaded) = match block {
                Block::Wide { rows, .. } => self.rows.lend(rows, device)?,
                Block::Inline(bytes) => (
                    device.retained_constant(bytes).map_err(fault)?,
                    bytes.len() as u64,
                ),
            };
            self.uploaded_bytes += uploaded;
            words.extend(
                n::ImageMapSlice {
                    binding,
                    count,
                    address: slice.address(),
                }
                .words()
                .into_iter()
                .flat_map(u32::to_le_bytes),
            );
            slices.push(slice);
        }
        let header = device.retained_constant(&words).map_err(fault)?;
        self.uploaded_bytes += words.len() as u64;
        self.segmented_headers += 1;
        self.segmented_header_bytes += words.len() as u64;
        Ok(Some((header, slices)))
    }

    pub fn resident_totals(&self) -> impl std::fmt::Display + '_ {
        struct Display<'a>(&'a Directories);
        impl std::fmt::Display for Display<'_> {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(
                    f,
                    "directory_segmented_headers={} directory_segmented_header_bytes={} {}",
                    self.0.segmented_headers, self.0.segmented_header_bytes, self.0.rows
                )
            }
        }
        Display(self)
    }

    pub fn totals(&self) -> (u64, u64) {
        (self.reused, self.uploaded_bytes)
    }
}
