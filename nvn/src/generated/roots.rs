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

pub(super) fn publish(
    tape: Option<&mut Roots>,
    slots: Range<usize>,
    inputs: &[(u8, StageRoot)],
    count: usize,
    ordinary_control: bool,
    mut emit: impl FnMut(&[u8]) -> Result<(), Error>,
    mut work: Option<&mut [u64]>,
) -> Result<bool, Error> {
    const ZERO: [u8; 64] = [0; 64];
    let mut target = tape.map(|tape| {
        let rows = tape.rows[slots].iter_mut().peekable();
        (&mut tape.storage, rows)
    });
    let mut next = 0;
    let mut complete = !inputs.is_empty();
    for (stage, root) in inputs {
        let at = usize::from(*stage);
        if at >= count {
            break;
        }
        if next != at {
            emit(&ZERO[..(at - next) * 8])?;
        }
        // Both streams use the Vulkan stage order established at admission.
        // A changed stage set can leave an older tape row unused.
        let address = if let Some((storage, rows)) = &mut target
            && let StageRoot::Image(image) = root
        {
            while rows.next_if(|row| row.stage < *stage).is_some() {}
            if let Some(slot) = rows.next_if(|row| row.stage == *stage)
                && slot.len >= image.contents().bytes
            {
                if ordinary_control {
                    // Keep the same slot/ordinal qualification and token
                    // layout; only the address of the image changes.
                    static REACHED: std::sync::Once = std::sync::Once::new();
                    REACHED.call_once(|| {
                        eprintln!("nvn: explicit tape ordinary stage root control reached")
                    });
                    root.address()?
                } else {
                    let address = storage.address + slot.offset as u64;
                    if slot
                        .previous
                        .as_ref()
                        .is_none_or(|old| !Arc::ptr_eq(old, image.contents()))
                    {
                        image.contents().publish(
                            address,
                            slot.previous.as_deref(),
                            |offset, data| {
                                storage.write_private(slot.offset + offset, data)?;
                                if let Some(work) = work.as_deref_mut() {
                                    work[1] += data.len() as u64;
                                }
                                Ok(())
                            },
                        )?;
                        slot.previous = Some(image.contents().clone());
                    }
                    if let Some(work) = work.as_deref_mut() {
                        work[0] += 1;
                    }
                    address
                }
            } else {
                complete = false;
                root.address()?
            }
        } else {
            complete = false;
            root.address()?
        };
        emit(&address.to_ne_bytes())?;
        next = at + 1;
    }
    if next < count {
        emit(&ZERO[..(count - next) * 8])?;
    }
    Ok(complete)
}

impl Roots {
    pub fn retained_bytes(&self) -> u64 {
        self.storage.leased_bytes()
            + (self.rows.capacity() * std::mem::size_of::<Row>()) as u64
            + self.rows.iter().map(|row| row.len as u64).sum::<u64>()
    }
}
