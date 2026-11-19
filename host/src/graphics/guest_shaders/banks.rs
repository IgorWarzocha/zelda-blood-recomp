//! Queue binding state and the native compiler's NVN2 constant banks.
use super::*;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Range {
    pub address: u64,
    pub size: u64,
}

#[derive(Clone)]
pub(crate) struct Bindings {
    pub ubo: [Range; 18],
    pub ssbo: [Range; 16],
    pub textures: [u64; 128],
    pub samplers: [u64; 128],
    pub images: [u64; 32],
    pub roots: [[u32; 64]; 8],
}

impl Default for Bindings {
    fn default() -> Self {
        Self {
            ubo: Default::default(),
            ssbo: Default::default(),
            textures: [0; 128],
            samplers: [0; 128],
            images: [0; 32],
            roots: [[0; 64]; 8],
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum Launch {
    Compute([u32; 3]),
    /// The consumer must patch bytes 4..16 of C0 from the actual indirect
    /// argument buffer, after its writer and before the dispatch.
    ComputeIndirect,
    Graphics([u32; 6]),
}

pub(crate) enum Bank {
    Empty,
    Bytes(Arc<[u8]>),
    /// Reuse the retained source allocation instead of copying C1 per draw.
    Source {
        offset: usize,
        len: usize,
    },
    Guest(Range),
}

pub(crate) struct Banks {
    pub banks: [Bank; n::CBUF_COUNT],
}

impl Banks {
    pub(crate) fn new(
        info: n::ProgramInfo,
        bindings: &Bindings,
        launch: Launch,
        uses: &[n::ConstantUse],
    ) -> Result<Self, BootFault> {
        let mut banks = std::array::from_fn(|_| Bank::Empty);
        for usage in uses {
            let slot = usize::from(usage.bank);
            let Some(bank) = banks.get_mut(slot) else {
                return Err(fault("invalid compiler constant-bank number"));
            };
            if !matches!(bank, Bank::Empty) {
                continue;
            }
            *bank = match slot {
                0 => Bank::Bytes(bindings.driver(info, launch)?.into()),
                1 if info.constants_bytes != 0 => Bank::Source {
                    offset: info.constants_offset as usize,
                    len: info.constants_bytes as usize,
                },
                1 => Bank::Empty,
                2 if info.stage != n::Stage::Compute => Bank::Bytes(bindings.handles().into()),
                2 => Bank::Empty,
                17 if info.stage != n::Stage::Geometry => {
                    let bytes: Vec<_> = bindings.roots[0]
                        .iter()
                        .flat_map(|word| word.to_le_bytes())
                        .collect();
                    Bank::Bytes(bytes.into())
                }
                i => Bank::Guest(bindings.ubo[i - 3]),
            };
        }
        Ok(Self { banks })
    }

    pub(crate) fn word(&self, source: &n::Source, bank: u8, byte: u32) -> Option<u32> {
        let bytes = match self.banks.get(usize::from(bank))? {
            Bank::Empty | Bank::Guest(_) => return None,
            Bank::Bytes(bytes) => bytes,
            Bank::Source { offset, len } => {
                source.code().get(*offset..offset.checked_add(*len)?)?
            }
        };
        let start = byte as usize;
        Some(u32::from_le_bytes(
            bytes.get(start..start.checked_add(4)?)?.try_into().ok()?,
        ))
    }
}

fn word(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn long(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

fn range(bytes: &mut [u8], at: usize, value: Range) -> Result<(), BootFault> {
    let size =
        u32::try_from(value.size).map_err(|_| fault("NVN binding size exceeds driver ABI"))?;
    long(bytes, at, value.address);
    word(bytes, at + 8, size);
    Ok(())
}

impl Bindings {
    fn driver(&self, info: n::ProgramInfo, launch: Launch) -> Result<Vec<u8>, BootFault> {
        if info.stage == n::Stage::Compute {
            let groups = match launch {
                Launch::Compute(groups) => Some(groups),
                Launch::ComputeIndirect => None,
                _ => return Err(fault("graphics launch supplied to NVN compute")),
            };
            return self.compute_driver(info.driver, groups);
        }
        let Launch::Graphics(words) = launch else {
            return Err(fault("compute launch supplied to NVN graphics"));
        };
        let n::DriverKind::Graphics { storage_byte } = info.driver.kind else {
            return Err(fault("invalid NVN graphics driver layout"));
        };
        let mut out = vec![0; 0x1000];
        let storage = storage_byte as usize;
        if storage
            .checked_add(self.ssbo.len() * 16)
            .is_none_or(|end| end > out.len())
        {
            return Err(fault("NVN graphics storage table exceeds C0"));
        }
        for (index, value) in self.ubo[..16].iter().copied().enumerate() {
            range(&mut out, 0x210 + index * 16, value)?;
        }
        for (index, value) in self.ssbo.iter().copied().enumerate() {
            range(&mut out, storage + index * 16, value)?;
        }
        word(&mut out, 0x610, 2047f32.to_bits());
        for (at, value) in [0x644, 0x648, 0x8e0, 0x8e4, 0x8e8, 0x8f0]
            .into_iter()
            .zip(words)
        {
            word(&mut out, at, value);
        }
        Ok(out)
    }

    fn compute_driver(
        &self,
        layout: n::DriverLayout,
        groups: Option<[u32; 3]>,
    ) -> Result<Vec<u8>, BootFault> {
        let end = layout.image_start() as usize + usize::from(layout.images) * 8;
        if layout.kind != n::DriverKind::Compute
            || layout.roots.iter().any(|&n| n > 64)
            || layout.uniform_buffers > 16
            || usize::from(layout.storage_buffers) > self.ssbo.len()
            || usize::from(layout.textures) > self.textures.len()
            || usize::from(layout.images) > self.images.len()
            || end > 0x800
        {
            return Err(fault("NVN compute tables exceed C0"));
        }
        let mut out = vec![0; 0x800];
        if let Some(groups) = groups {
            for (i, value) in groups.into_iter().enumerate() {
                word(&mut out, 4 + i * 4, value);
            }
        }
        let mut at = 16;
        for (root, count) in self.roots.iter().zip(layout.roots) {
            for &value in &root[..usize::from(count)] {
                word(&mut out, at, value);
                at += 4;
            }
            at = at.div_ceil(16) * 16;
        }
        debug_assert_eq!(at, layout.root_end() as usize);
        for (values, count) in [
            (self.ubo.as_slice(), layout.uniform_buffers),
            (self.ssbo.as_slice(), layout.storage_buffers),
        ] {
            for &value in &values[..usize::from(count)] {
                range(&mut out, at, value)?;
                at += 16;
            }
        }
        for (values, count) in [
            (self.textures.as_slice(), layout.textures),
            (self.images.as_slice(), layout.images),
        ] {
            for &value in &values[..usize::from(count)] {
                long(&mut out, at, value);
                at += 8;
            }
        }
        Ok(out)
    }

    fn handles(&self) -> Vec<u8> {
        let mut out = vec![0; 0x568];
        for (offset, handles) in [
            (0x20, &self.textures[..32]),
            (0x120, &self.images[..9]),
            (0x168, self.samplers.as_slice()),
        ] {
            for (i, &handle) in handles.iter().enumerate() {
                long(&mut out, offset + i * 8, handle);
            }
        }
        out
    }
}
