//! Private physically-retired lanes for the exact original ordinal words.
//! The current launch continues to own every reachable cell and target.
use super::storage::Storage;
use crate::{Error, context::Context};
use ash::vk;
use native_vk::graphics::{OrdinalOperand, TAPE_ORDINAL_END};
use std::{ops::Range, sync::Arc};

const LIMIT: usize = 1 << 20;

#[derive(Default)]
pub(super) struct Plan {
    size: usize,
    slots: Vec<Slot>,
}

struct Slot {
    binding: usize,
    offset: usize,
    capacity: u32,
    last: Option<Arc<[(u32, u32)]>>,
}

pub(super) struct Slots {
    storage: Storage,
    slots: Vec<Slot>,
}

impl Plan {
    pub fn add(&mut self, operands: &[OrdinalOperand]) -> Range<usize> {
        let start = self.slots.len();
        for (binding, operand) in operands.iter().enumerate() {
            let Some(last) = operand.values.as_ref().and_then(|v| v.last()) else {
                continue;
            };
            let capacity = (last.0 + 1).next_power_of_two().min(TAPE_ORDINAL_END);
            let next = self.size + capacity as usize * 4;
            if next > LIMIT || last.0 >= capacity {
                continue;
            }
            self.slots.push(Slot {
                binding,
                offset: self.size,
                capacity,
                last: None,
            });
            self.size = next;
        }
        start..self.slots.len()
    }

    pub fn allocate(self, ctx: &Arc<Context>) -> Result<Option<Slots>, Error> {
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
        if storage.address == 0 || storage.address % 4 != 0 {
            return Ok(None);
        }
        Ok(Some(Slots {
            storage,
            slots: self.slots,
        }))
    }
}

impl Slots {
    pub fn publish(
        &mut self,
        slots: Range<usize>,
        operands: &[OrdinalOperand],
        roots: &[u8],
        mut emit: impl FnMut(&[u8]) -> Result<(), Error>,
        mut work: Option<&mut [u64]>,
    ) -> Result<(), Error> {
        let mut first = 0;
        for slot in &mut self.slots[slots] {
            let Some(operand) = operands.get(slot.binding) else {
                continue;
            };
            let at = slot.binding * 8;
            let original = u64::from_ne_bytes(roots[at..at + 8].try_into().unwrap());
            let Some(words) = operand.values.as_ref().filter(|words| {
                operand.address == original
                    && words.last().is_some_and(|(last, _)| *last < slot.capacity)
            }) else {
                continue;
            };
            if !slot
                .last
                .as_ref()
                .is_some_and(|last| Arc::ptr_eq(last, words))
            {
                publish(
                    &mut self.storage,
                    slot,
                    words,
                    work.as_deref_mut().map(|work| &mut work[1]),
                )?;
                slot.last = Some(words.clone());
            }
            emit(&roots[first..at])?;
            emit(&(self.storage.address + slot.offset as u64).to_ne_bytes())?;
            first = at + 8;
            if let Some(work) = work.as_deref_mut() {
                work[0] += 1;
                work[2] -= 1;
            }
        }
        emit(&roots[first..])
    }

    pub fn retained_bytes(&self) -> u64 {
        self.storage.leased_bytes()
            + (self.slots.capacity() * std::mem::size_of::<Slot>()) as u64
            + self
                .slots
                .iter()
                .filter_map(|slot| slot.last.as_ref())
                .map(|words| std::mem::size_of_val(&**words) as u64)
                .sum::<u64>()
    }
}

fn publish(
    storage: &mut Storage,
    slot: &Slot,
    words: &[(u32, u32)],
    mut written: Option<&mut u64>,
) -> Result<(), Error> {
    let mut prior = slot.last.as_deref().unwrap_or_default().iter().peekable();
    let mut bytes = [0u8; 1024];
    let mut first = 0;
    let mut used = 0;
    for &(ordinal, value) in words {
        while prior.peek().is_some_and(|old| old.0 < ordinal) {
            prior.next();
        }
        if prior.peek().is_some_and(|old| **old == (ordinal, value)) {
            continue;
        }
        if used != 0 && (first + (used / 4) as u32 != ordinal || used == bytes.len()) {
            storage.write_private(slot.offset + first as usize * 4, &bytes[..used])?;
            if let Some(written) = written.as_deref_mut() {
                *written += used as u64;
            }
            used = 0;
        }
        if used == 0 {
            first = ordinal;
        }
        bytes[used..used + 4].copy_from_slice(&value.to_ne_bytes());
        used += 4;
    }
    if used != 0 {
        storage.write_private(slot.offset + first as usize * 4, &bytes[..used])?;
        if let Some(written) = written {
            *written += used as u64;
        }
    }
    Ok(())
}
