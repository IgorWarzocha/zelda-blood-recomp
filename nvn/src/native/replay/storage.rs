//! Guarded storage roots are resolved from current ordered guest-visible
//! bytes. Overlapping recorded compute writes drain before each host read.
use super::{Error, Executor, Range, Runtime};
use shader::{Resource, TranslatedShader};

impl Executor {
    pub(super) fn guarded_storage(
        &mut self,
        runtime: &Runtime,
        resource: &Resource,
        shader: &TranslatedShader,
        control: &[u8],
        code: &[u8],
        stage: usize,
    ) -> Result<Range, Error> {
        let offset = usize::from(resource.handle) * 4;
        let mut range = match resource.cbuf_slot {
            0 => {
                let bank = if let Some(layout) = shader.c0 {
                    self.c0(layout, stage)?
                } else {
                    self.driver_bank(stage)?
                };
                let bytes = bank.get(offset..offset + 8).ok_or(Error::Argument)?;
                let address = u64::from_le_bytes(bytes.try_into().unwrap());
                let (uniform, storage, end) = if let Some(layout) = shader.c0 {
                    let uniform = super::descriptors::root_end(layout);
                    let storage = uniform + usize::from(layout.ubos) * 16;
                    (uniform, storage, storage + usize::from(layout.ssbos) * 16)
                } else {
                    (0x210, 0x310, 0x410)
                };
                let typed = offset >= uniform && offset < end && (offset - uniform) % 16 == 0;
                let _ = storage;
                let size = if typed {
                    u64::from(u32::from_le_bytes(
                        bank[offset + 8..offset + 12].try_into().unwrap(),
                    ))
                } else {
                    0
                };
                Range {
                    address: if typed && size == 0 { 0 } else { address },
                    size,
                }
            }
            1 => {
                let start = u32::from_le_bytes(control[0x700..0x704].try_into().unwrap()) as usize;
                match code.get(start + offset..start + offset + 8) {
                    Some(bytes) => Range {
                        address: u64::from_le_bytes(bytes.try_into().unwrap()),
                        size: 0,
                    },
                    None => Range::default(),
                }
            }
            17 if stage != 2 => {
                let words = &self.roots[stage][0];
                if offset > 248 {
                    Range::default()
                } else {
                    Range {
                        address: u64::from(words[offset / 4])
                            | u64::from(words[offset / 4 + 1]) << 32,
                        size: 0,
                    }
                }
            }
            3..=20 => {
                let uniform = self.ubos[stage][(resource.cbuf_slot - 3) as usize];
                if uniform.address == 0
                    || (offset as u64)
                        .checked_add(8)
                        .is_none_or(|end| end > uniform.size)
                {
                    Range::default()
                } else {
                    self.materialize_texture_address(
                        runtime,
                        uniform
                            .address
                            .checked_add(offset as u64)
                            .ok_or(Error::Argument)?,
                        8,
                    )?;
                    let bytes = runtime.uniform_read(
                        uniform
                            .address
                            .checked_add(offset as u64)
                            .ok_or(Error::Argument)?,
                        8,
                    )?;
                    Range {
                        address: u64::from_le_bytes(bytes.try_into().unwrap()),
                        size: 0,
                    }
                }
            }
            _ => Range::default(),
        };
        for &offset in &resource.pointer_offsets {
            if range.address == 0
                || (range.size != 0
                    && u64::from(offset)
                        .checked_add(8)
                        .is_none_or(|end| end > range.size))
            {
                return Ok(Range::default());
            }
            let address = range
                .address
                .checked_add(u64::from(offset))
                .ok_or(Error::Argument)?;
            // Reject out-of-pool pointers as unbound, matching the guarded
            // shader ABI rather than letting a host read escape its resource.
            let mapped = runtime.gpu_spans(address, 8).is_ok();
            if !mapped {
                return Ok(Range::default());
            }
            self.materialize_texture_address(runtime, address, 8)?;
            let bytes = runtime.gpu_read(address, 8)?;
            range = Range {
                address: u64::from_le_bytes(bytes.try_into().unwrap()),
                size: 0,
            };
        }
        Ok(range)
    }
}

impl Executor {
    pub(super) fn storage(
        &mut self,
        runtime: &Runtime,
        resource: &Resource,
        stage: usize,
    ) -> Result<Range, Error> {
        let offset = usize::from(resource.handle) * 4;
        if resource.cbuf_slot == 0 {
            let (uniform_at, storage_at) = (
                0x210,
                match stage {
                    0 => 0x110,
                    1 => 0x510,
                    2 => 0x410,
                    5 => 0x310,
                    6 => 0x670,
                    7 => 0x770,
                    _ => return Err(Error::Unsupported("storage table stage".into())),
                },
            );
            if stage == 5
                && offset >= uniform_at
                && offset < uniform_at + 0x100
                && (offset - uniform_at) % 16 == 0
            {
                return self.ubos[stage]
                    .get((offset - uniform_at) / 16)
                    .copied()
                    .ok_or(Error::Argument);
            }
            if offset >= storage_at
                && offset < storage_at + 0x100
                && (offset - storage_at) % 16 == 0
            {
                return self.ssbos[stage]
                    .get((offset - storage_at) / 16)
                    .copied()
                    .ok_or(Error::Argument);
            }
        }
        if (3..21).contains(&resource.cbuf_slot) {
            let uniform = self.ubos[stage][(resource.cbuf_slot - 3) as usize];
            if (offset as u64)
                .checked_add(8)
                .is_none_or(|end| end > uniform.size)
            {
                return Err(Error::Argument);
            }
            self.materialize_texture_address(
                runtime,
                uniform
                    .address
                    .checked_add(offset as u64)
                    .ok_or(Error::Argument)?,
                8,
            )?;
            let bytes = runtime.uniform_read(
                uniform
                    .address
                    .checked_add(offset as u64)
                    .ok_or(Error::Argument)?,
                8,
            )?;
            return Ok(Range {
                address: u64::from_le_bytes(bytes.try_into().unwrap()),
                size: 0,
            });
        }
        Err(Error::Unsupported("storage table layout".into()))
    }
}
