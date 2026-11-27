//! Immutable stage headers may use a tape-local address. All of their
//! original pointers, limits and fault lanes still come from the invocation.
use super::storage::Storage;
use crate::{Error, ImmutableRoot, context::Context};
use ash::vk;
use std::{ops::Range, sync::Arc};

#[derive(Default)]
pub(super) struct Plan {
    size: usize,
    rows: Vec<Row>,
}

struct Row {
    stage: u8,
    offset: usize,
    len: usize,
    previous: Option<ImmutableRoot>,
}

pub(super) struct Roots {
    // Separate from the DGC input buffer: the driver preprocesses the
    // fixed pointers, not the pointed-to shader data.
    storage: Storage,
    rows: Vec<Row>,
}

impl Plan {
    pub fn add(&mut self, inputs: &[(u8, ImmutableRoot)], stage_bytes: u32) -> Range<usize> {
        let start = self.rows.len();
        for (stage, input) in inputs {
            if u32::from(*stage) * 8 >= stage_bytes {
                continue;
            }
            let offset = self.size.next_multiple_of(16);
            self.rows.push(Row {
                stage: *stage,
                offset,
                len: input.len,
                previous: None,
            });
            self.size = offset + input.len;
        }
        self.rows[start..].sort_by_key(|row| row.stage);
        start..self.rows.len()
    }

    pub fn allocate(self, ctx: &Arc<Context>) -> Result<Option<Roots>, Error> {
        if self.size == 0 || self.size as u64 > ctx.caps.max_buffer_allocation_bytes {
            return Ok(None);
        }
        let storage = match Storage::new(ctx, self.size as u64, None) {
            Ok(storage) => storage,
            Err(Error::Vulkan(
                vk::Result::ERROR_OUT_OF_DEVICE_MEMORY | vk::Result::ERROR_OUT_OF_HOST_MEMORY,
            )) => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if storage.address == 0 || storage.address % 16 != 0 {
            return Ok(None);
        }
        Ok(Some(Roots {
            storage,
            rows: self.rows,
        }))
    }
}

impl Roots {
    pub fn publish(
        &mut self,
        slots: Range<usize>,
        inputs: &[(u8, ImmutableRoot)],
        record: &[u64],
        mut emit: impl FnMut(&[u8]) -> Result<(), Error>,
        work: &mut [u64; 3],
    ) -> Result<bool, Error> {
        let mut complete = true;
        let mut first = 0;
        for slot in &mut self.rows[slots] {
            let at = usize::from(slot.stage);
            if at < first {
                complete = false;
                continue;
            }
            let original = record[at];
            let Some((_, input)) = inputs.iter().find(|(stage, input)| {
                *stage == slot.stage && input.len == slot.len && input.source_address == original
            }) else {
                complete = false;
                continue;
            };
            if slot
                .previous
                .as_ref()
                .is_none_or(|old| !Arc::ptr_eq(&old.words, &input.words))
            {
                if slot
                    .previous
                    .as_ref()
                    .is_none_or(|old| old.bytes() != input.bytes())
                {
                    self.storage.write_private(slot.offset, input.bytes())?;
                    work[1] += slot.len as u64;
                }
                slot.previous = Some(input.clone());
            }
            emit(bytes(&record[first..at]))?;
            emit(&(self.storage.address + slot.offset as u64).to_ne_bytes())?;
            first = at + 1;
            work[0] += 1;
        }
        emit(bytes(&record[first..]))?;
        Ok(complete)
    }

    pub fn retained_bytes(&self) -> u64 {
        // Charge every held publication shadow conservatively, even if
        // different slots physically share the same original Arc.
        self.storage.leased_bytes()
            + (self.rows.capacity() * std::mem::size_of::<Row>()) as u64
            + self.rows.iter().map(|row| row.len as u64).sum::<u64>()
    }
}

pub(super) fn bytes(words: &[u64]) -> &[u8] {
    // The packet owns initialized native addresses without padding.
    unsafe { std::slice::from_raw_parts(words.as_ptr().cast(), std::mem::size_of_val(words)) }
}
