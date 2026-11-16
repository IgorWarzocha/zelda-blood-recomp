//! One checked layout, filled once from this attempt's immutable bank owners.
use super::Error;
use shader::native as n;
use std::sync::Arc;

#[derive(Clone, Copy)]
struct Region {
    offset: usize,
    end: usize,
    bytes: u32,
}

struct Layout {
    bytes: usize,
}

impl Layout {
    fn reserve(&mut self, bytes: usize) -> Result<Region, Error> {
        let size = u32::try_from(bytes).map_err(|_| Error::Argument)?;
        let offset = self.bytes.checked_add(15).ok_or(Error::Argument)? & !15;
        let end = offset.checked_add(bytes).ok_or(Error::Argument)?;
        self.bytes = end;
        Ok(Region {
            offset,
            end,
            bytes: size,
        })
    }
}

impl Region {
    fn address(self, base: u64) -> Result<u64, vk::Error> {
        base.checked_add(self.offset as u64)
            .ok_or(vk::Error::Memory)
    }

    fn begin(
        self,
        write: &mut dyn FnMut(&[u8]) -> Result<(), vk::Error>,
        cursor: &mut usize,
    ) -> Result<(), vk::Error> {
        let padding = self.offset.checked_sub(*cursor).ok_or(vk::Error::Memory)?;
        write_zeros(write, padding)?;
        *cursor = self.end;
        Ok(())
    }
}

struct Bank {
    slot: usize,
    region: Region,
    data: Arc<[u8]>,
}

pub(super) struct Banks {
    layout: Layout,
    banks: Vec<Bank>,
}

impl Banks {
    pub(super) fn new() -> Self {
        Self {
            layout: Layout {
                bytes: n::ROOT_WORDS * 4,
            },
            banks: Vec::new(),
        }
    }

    pub(super) fn bank(&mut self, slot: usize, data: Arc<[u8]>) -> Result<(u64, u32), Error> {
        let region = self.layout.reserve(data.len())?;
        self.banks.push(Bank { slot, region, data });
        Ok((region.offset as u64, region.bytes))
    }

    // The companion path retains the original pre-map arena, including its
    // zero root header. Normal recording never materialises this CPU copy.
    pub(super) fn snapshot(&self) -> Arc<[u8]> {
        let mut bytes = vec![0; self.layout.bytes];
        for bank in &self.banks {
            bytes[bank.region.offset..bank.region.end].copy_from_slice(&bank.data);
        }
        bytes.into()
    }

    pub(super) fn finish<'a>(
        mut self,
        hints: &'a [n::MemorySpan],
        spans: &'a [n::MemorySpan],
        capture_scalars: bool,
    ) -> Result<Plan<'a>, Error> {
        let hints = Section::new(&mut self.layout, hints)?;
        let spans = Section::new(&mut self.layout, spans)?;
        let fault_words = n::FAULT_WORDS
            .checked_add(if capture_scalars {
                n::FAULT_CAPTURE_WORDS
            } else {
                0
            })
            .ok_or(Error::Argument)?;
        let fault = self
            .layout
            .reserve(fault_words.checked_mul(4).ok_or(Error::Argument)?)?;
        Ok(Plan {
            banks: self,
            hints,
            spans,
            fault,
        })
    }
}

struct Section<'a> {
    region: Option<Region>,
    records: &'a [n::MemorySpan],
    count: u32,
}

impl<'a> Section<'a> {
    fn new(layout: &mut Layout, records: &'a [n::MemorySpan]) -> Result<Self, Error> {
        let count = u32::try_from(records.len()).map_err(|_| Error::Argument)?;
        let region = if records.is_empty() {
            None
        } else {
            let bytes = records
                .len()
                .checked_mul(n::MEMORY_SPAN_WORDS)
                .and_then(|words| words.checked_mul(4))
                .ok_or(Error::Argument)?;
            Some(layout.reserve(bytes)?)
        };
        Ok(Self {
            region,
            records,
            count,
        })
    }

    fn fill(
        &self,
        write: &mut dyn FnMut(&[u8]) -> Result<(), vk::Error>,
        cursor: &mut usize,
    ) -> Result<(), vk::Error> {
        let Some(region) = self.region else {
            return Ok(());
        };
        region.begin(write, cursor)?;
        for record in self.records {
            write_words(write, record.words())?;
        }
        Ok(())
    }
}

pub(super) struct Plan<'a> {
    banks: Banks,
    hints: Section<'a>,
    spans: Section<'a>,
    fault: Region,
}

impl Plan<'_> {
    pub(super) fn size(&self) -> u64 {
        self.banks.layout.bytes as u64
    }

    pub(super) fn fault_offset(&self) -> u64 {
        self.fault.offset as u64
    }

    pub(super) fn internal_banks(&self) -> Vec<(usize, u64, u32)> {
        self.banks
            .banks
            .iter()
            .map(|bank| (bank.slot, bank.region.offset as u64, bank.region.bytes))
            .collect()
    }

    pub(super) fn fill(
        &self,
        base: u64,
        write: &mut dyn FnMut(&[u8]) -> Result<(), vk::Error>,
        root: &mut n::RootState,
        cookie: u32,
    ) -> Result<(), vk::Error> {
        for bank in &self.banks.banks {
            *root.constants.get_mut(bank.slot).ok_or(vk::Error::Memory)? = n::ConstantBank {
                address: bank.region.address(base)?,
                bytes: bank.region.bytes,
                flags: n::ACCESS_READ,
            };
        }
        root.hint_count = self.hints.count;
        root.memory_count = self.spans.count;
        if let Some(region) = self.hints.region {
            root.hint_address = region.address(base)?;
        }
        if let Some(region) = self.spans.region {
            root.memory_address = region.address(base)?;
        }
        root.fault_address = self.fault.address(base)?;
        write_words(write, root.words())?;
        let mut cursor = n::ROOT_WORDS * 4;
        for bank in &self.banks.banks {
            bank.region.begin(write, &mut cursor)?;
            write(&bank.data)?;
        }
        self.hints.fill(write, &mut cursor)?;
        self.spans.fill(write, &mut cursor)?;
        self.fault.begin(write, &mut cursor)?;
        let mut fault = [0u32; n::FAULT_WORDS];
        fault[0] = 1;
        fault[7] = cookie;
        write_words(write, fault)?;
        write_zeros(write, self.fault.bytes as usize - n::FAULT_WORDS * 4)?;
        if cursor != self.banks.layout.bytes {
            return Err(vk::Error::Memory);
        }
        Ok(())
    }
}

fn write_words<const N: usize>(
    write: &mut dyn FnMut(&[u8]) -> Result<(), vk::Error>,
    words: [u32; N],
) -> Result<(), vk::Error> {
    write(words.map(u32::to_le_bytes).as_flattened())
}

fn write_zeros(
    write: &mut dyn FnMut(&[u8]) -> Result<(), vk::Error>,
    mut bytes: usize,
) -> Result<(), vk::Error> {
    const ZERO: [u8; 256] = [0; 256];
    while bytes != 0 {
        let count = bytes.min(ZERO.len());
        write(&ZERO[..count])?;
        bytes -= count;
    }
    Ok(())
}
