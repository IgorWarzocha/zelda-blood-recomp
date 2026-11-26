//! Explicit token rows keep their stable BDA. Its pointee is published by
//! the current invocation directly into the exclusively leased shader storage.
use super::storage::Storage;
use crate::{Error, StageRoot, context::Context, operands::Contents};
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
    previous: Option<Arc<Contents>>,
}

pub(super) struct Roots {
    storage: Storage,
    rows: Vec<Row>,
}

impl Plan {
    pub fn add(&mut self, inputs: &[(u8, StageRoot)], count: usize) -> Range<usize> {
        let start = self.rows.len();
        for (stage, root) in inputs {
            let StageRoot::Image(image) = root else {
                continue;
            };
            if usize::from(*stage) >= count {
                continue;
            }
            let len = image.contents().bytes;
            let offset = self.size.next_multiple_of(16);
            self.rows.push(Row {
                stage: *stage,
                offset,
                len,
                previous: None,
            });
            self.size = offset + len;
        }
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
            )) => return Ok(None),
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

pub(super) fn place(
    mut tape: Option<&mut Roots>,
    slots: Range<usize>,
    inputs: &[(u8, StageRoot)],
    count: usize,
    work: &mut [u64; 3],
) -> Result<([u64; 8], bool), Error> {
    let mut addresses = [0; 8];
    let mut complete = !inputs.is_empty();
    for (stage, root) in inputs {
        let at = usize::from(*stage);
        if at >= count {
            continue;
        }
        if let StageRoot::Image(image) = root
            && let Some(tape) = tape.as_deref_mut()
            && let Some(slot) = tape.rows[slots.clone()]
                .iter_mut()
                .find(|row| row.stage == *stage && row.len >= image.contents().bytes)
        {
            let address = tape.storage.address + slot.offset as u64;
            if slot
                .previous
                .as_ref()
                .is_none_or(|old| !Arc::ptr_eq(old, image.contents()))
            {
                image
                    .contents()
                    .publish(address, slot.previous.as_deref(), |offset, data| {
                        tape.storage.write_private(slot.offset + offset, data)?;
                        work[1] += data.len() as u64;
                        Ok(())
                    })?;
                slot.previous = Some(image.contents().clone());
            }
            addresses[at] = address;
            work[0] += 1;
        } else {
            addresses[at] = root.address()?;
            complete = false;
        }
    }
    Ok((addresses, complete))
}

impl Roots {
    pub fn retained_bytes(&self) -> u64 {
        self.storage.leased_bytes()
            + (self.rows.capacity() * std::mem::size_of::<Row>()) as u64
            + self.rows.iter().map(|row| row.len as u64).sum::<u64>()
    }
}

pub(super) fn bytes(words: &[u64]) -> &[u8] {
    // The packet owns initialized native addresses without padding.
    unsafe { std::slice::from_raw_parts(words.as_ptr().cast(), std::mem::size_of_val(words)) }
}
