//! Exact logical windows of original immutable physical descriptor chunks.
//! A retained page is metadata, not a new descriptor or byte-authority receipt.
use super::*;
use std::sync::Weak;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(in crate::graphics) struct TexturePageKey {
    owner: usize,
    offset: u64,
    end: u64,
    first: u32,
}

#[derive(Clone)]
pub(in crate::graphics) struct TexturePage {
    slots: Arc<book::Chunk>,
    serial: u64,
    offset: u64,
    end: u64,
    first: u32,
}

pub(in crate::graphics) struct TexturePageSource(Weak<book::Chunk>);

impl TexturePageSource {
    pub(in crate::graphics) fn alive(&self) -> bool {
        self.0.strong_count() != 0
    }
}

impl TexturePage {
    pub(in crate::graphics) fn first(&self) -> u32 {
        self.first
    }

    pub(in crate::graphics) fn key(&self) -> TexturePageKey {
        TexturePageKey {
            owner: Arc::as_ptr(&self.slots) as usize,
            offset: self.offset,
            end: self.end,
            first: self.first,
        }
    }

    pub(in crate::graphics) fn source(&self) -> TexturePageSource {
        TexturePageSource(Arc::downgrade(&self.slots))
    }

    pub(in crate::graphics) fn capacity(&self) -> usize {
        self.slots.len()
    }

    pub(in crate::graphics) fn textures(
        &self,
    ) -> impl Iterator<Item = (u32, DescriptorTexture)> + '_ {
        self.slots
            .range((self.serial, self.offset)..(self.serial, self.end))
            .filter_map(|(&(_, at), slot)| {
                DescriptorTexture::from_slot(slot)
                    .map(|texture| (self.first + ((at - self.offset) / 32) as u32, texture))
            })
    }

    pub(in crate::graphics) fn texture(&self, id: u32) -> Option<DescriptorTexture> {
        let relative = u64::from(id.checked_sub(self.first)?) * 32;
        let at = self.offset.checked_add(relative)?;
        if at >= self.end {
            return None;
        }
        self.slots
            .get(&(self.serial, at))
            .and_then(DescriptorTexture::from_slot)
    }
}

impl ReadOwners {
    pub(in crate::graphics) fn texture_pages(&self, pool: &DescriptorPool) -> Vec<TexturePage> {
        let directory = &pool.0;
        let start = directory.pool.address + directory.offset;
        self.pools
            .descriptor_spans(
                &directory.pool,
                directory.offset,
                u64::from(directory.count) * 32,
            )
            .into_iter()
            .flat_map(|(address, serial, offset, size)| {
                self.descriptors.slots.pages(serial, offset, size).map(
                    move |(begin, end, slots)| TexturePage {
                        slots,
                        serial,
                        offset: begin,
                        end,
                        first: ((address - start + begin - offset) / 32) as u32,
                    },
                )
            })
            .collect()
    }
}
