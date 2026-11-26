//! Logical NVN2 driver inputs. The source owns offsets and byte writer precedence.
use super::{DriverKind, ProgramInfo, Stage};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrivateTable {
    Uniform,
    Storage,
    Texture,
    Sampler,
    Image,
    Root(usize),
}

#[derive(Clone, Copy, Debug)]
pub struct PrivateRun {
    pub table: PrivateTable,
    pub count: usize,
    start: usize,
    stride: usize,
    width: usize,
}

pub struct PrivateBankLayout {
    len: usize,
    runs: Box<[PrivateRun]>,
    launch: &'static [usize],
    literal: Option<(usize, u32)>,
    aligned: bool,
}

#[derive(Clone, Copy)]
enum Origin {
    Run(usize, usize, usize),
    Launch(usize),
    Literal(u32),
}

impl PrivateBankLayout {
    pub fn new(info: ProgramInfo, bank: usize) -> Option<Self> {
        use PrivateTable::*;
        let mut runs = Vec::new();
        let mut add = |start, table, count: usize, stride| {
            let width = match table {
                Uniform | Storage => 12,
                Root(_) => 4,
                _ => 8,
            };
            if count != 0 {
                runs.push(PrivateRun {
                    table,
                    count,
                    start,
                    stride,
                    width,
                });
            }
        };
        let (len, launch, literal): (_, &'static [usize], _) = match bank {
            0 if info.stage == Stage::Compute => {
                let layout = info.driver;
                let mut start = 16;
                for (i, count) in layout.roots.into_iter().enumerate() {
                    add(start, Root(i), usize::from(count), 4);
                    start = (start + usize::from(count) * 4).next_multiple_of(16);
                }
                for (table, count, stride) in [
                    (Uniform, layout.uniform_buffers, 16),
                    (Storage, layout.storage_buffers, 16),
                    (Texture, layout.textures, 8),
                    (Image, layout.images, 8),
                ] {
                    add(start, table, usize::from(count), stride);
                    start += usize::from(count) * stride;
                }
                (0x800, &[4, 8, 12], None)
            }
            0 => {
                let DriverKind::Graphics { storage_byte } = info.driver.kind else {
                    return None;
                };
                add(0x210, Uniform, 16, 16);
                add(storage_byte as usize, Storage, 16, 16);
                (
                    0x1000,
                    &[0x644, 0x648, 0x8e0, 0x8e4, 0x8e8, 0x8f0],
                    Some((0x610, 2047f32.to_bits())),
                )
            }
            2 if info.stage != Stage::Compute => {
                add(0x20, Texture, 32, 8);
                add(0x120, Image, 9, 8);
                add(0x168, Sampler, 128, 8);
                (0x568, &[], None)
            }
            17 if info.stage != Stage::Geometry => {
                add(0, Root(0), 64, 4);
                (256, &[], None)
            }
            _ => return None,
        };
        if runs.iter().any(|run| {
            run.start
                .checked_add(run.count * run.stride)
                .is_none_or(|end| end > len)
                || run.count > 128
        }) {
            return None;
        }
        let aligned = runs.iter().all(|run| run.start.is_multiple_of(4));
        Some(Self {
            len,
            launch,
            literal,
            aligned,
            runs: runs.into(),
        })
    }

    pub fn runs(&self) -> &[PrivateRun] {
        &self.runs
    }
    pub fn len(&self) -> usize {
        self.len
    }

    /// Read the little-endian logical value, including overlapping unaligned
    /// table writers, zero holes and buffer-slot padding beneath later writers.
    pub fn word(
        &self,
        byte: usize,
        launch: &[u32; 6],
        mut read: impl FnMut(usize, usize, usize) -> u32,
    ) -> Option<u32> {
        if byte.checked_add(4)? > self.len {
            return None;
        }
        if self.aligned && byte.is_multiple_of(4) {
            return Some(self.value(self.origin(byte).0, launch, &mut read));
        }
        let mut bytes = [0; 4];
        for (i, out) in bytes.iter_mut().enumerate() {
            let (origin, lane) = self.origin(byte + i);
            let word = self.value(origin, launch, &mut read);
            *out = word.to_le_bytes()[lane];
        }
        Some(u32::from_le_bytes(bytes))
    }

    pub fn dependencies(&self, byte: usize) -> (u16, u8) {
        let mut runs = 0;
        let mut launches = 0;
        for lane in 0..if self.aligned && byte.is_multiple_of(4) {
            1
        } else {
            4
        } {
            match self.origin(byte + lane).0 {
                Origin::Run(i, ..) => runs |= 1 << i,
                Origin::Launch(i) => launches |= 1 << i,
                Origin::Literal(_) => {}
            }
        }
        (runs, launches)
    }

    fn value(
        &self,
        origin: Origin,
        launch: &[u32; 6],
        read: &mut impl FnMut(usize, usize, usize) -> u32,
    ) -> u32 {
        match origin {
            Origin::Run(i, slot, lane) => read(i, slot, lane),
            Origin::Launch(i) => launch[i],
            Origin::Literal(word) => word,
        }
    }

    fn origin(&self, byte: usize) -> (Origin, usize) {
        if let Some(i) = self.launch.iter().position(|&start| byte & !3 == start) {
            return (Origin::Launch(i), byte % 4);
        }
        if let Some((start, word)) = self.literal
            && byte & !3 == start
        {
            return (Origin::Literal(word), byte % 4);
        }
        for (i, run) in self.runs.iter().enumerate().rev() {
            let Some(relative) = byte.checked_sub(run.start) else {
                continue;
            };
            let slot = relative / run.stride;
            let lane = relative % run.stride;
            if slot < run.count && lane < run.width {
                return (Origin::Run(i, slot, lane / 4), lane % 4);
            }
        }
        (Origin::Literal(0), 0)
    }
}
