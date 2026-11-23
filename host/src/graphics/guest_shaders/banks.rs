//! Queue binding state and the native compiler's NVN2 constant banks.
use super::*;
mod dependencies;
mod payload;
pub(super) mod program;
mod read;
pub(super) use payload::Payload;
pub(in crate::graphics) use read::{BindingRead, BindingWrites};

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct Range {
    pub address: u64,
    pub size: u64,
}

#[derive(Clone, PartialEq)]
pub(crate) struct Bindings {
    pub ubo: Table<Range, 18>,
    pub ssbo: Table<Range, 16>,
    pub textures: Table<u64, 128>,
    pub samplers: Table<u64, 128>,
    pub images: Table<u64, 32>,
    pub roots: Table<Table<u32, 64>, 8>,
}

// Recorded launches retain snapshots. A write forks only its own table;
// unchanged tables carry their identity into the next recipe comparison.
#[derive(Clone)]
pub(crate) struct Table<T, const N: usize>(Arc<[T; N]>);

impl<T: Default, const N: usize> Default for Table<T, N> {
    fn default() -> Self {
        Self(Arc::new(std::array::from_fn(|_| T::default())))
    }
}

impl<T: PartialEq, const N: usize> PartialEq for Table<T, N> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.as_ref() == other.0.as_ref()
    }
}

impl<T, const N: usize> std::ops::Deref for Table<T, N> {
    type Target = [T; N];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T, const N: usize> Table<T, N> {
    /// The scalar recorder route may mutate only an already exclusive table.
    /// A shared table stays on the ordinary COW path with host FP installed.
    pub(crate) fn try_mut(&mut self) -> Option<&mut [T; N]> {
        Arc::get_mut(&mut self.0)
    }
}

impl<T: Clone, const N: usize> std::ops::DerefMut for Table<T, N> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

impl Default for Bindings {
    fn default() -> Self {
        Self {
            ubo: Default::default(),
            ssbo: Default::default(),
            textures: Default::default(),
            samplers: Default::default(),
            images: Default::default(),
            roots: Default::default(),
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
    /// Only one native draw's BaseInstance may patch this C0 value. A
    /// multi-draw indirect caller needs independent roots or builtin lowering.
    GraphicsIndirect([u32; 6]),
    MeshIndirect {
        first_in_driver: bool,
        first_in_root: bool,
    },
}

impl Launch {
    pub(super) fn driver_patch(self) -> Option<(u64, u64)> {
        match self {
            Self::ComputeIndirect => Some((4, 12)),
            Self::GraphicsIndirect(_) => Some((0x644, 4)),
            Self::MeshIndirect {
                first_in_driver, ..
            } => Some((0x8e0, if first_in_driver { 20 } else { 12 })),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub(crate) enum Bank {
    Empty,
    Bytes(Payload),
    /// Reuse the retained source allocation instead of copying C1 per draw.
    Source {
        offset: usize,
        len: usize,
    },
    Guest(Range),
}

#[derive(Clone)]
pub(crate) struct Banks {
    pub banks: [Bank; n::CBUF_COUNT],
}

impl Bank {
    pub(super) fn same_owner(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Empty, Self::Empty) => true,
            (Self::Guest(a), Self::Guest(b)) => a == b,
            (Self::Source { offset: a, len: x }, Self::Source { offset: b, len: y }) => {
                a == b && x == y
            }
            (Self::Bytes(a), Self::Bytes(b)) => a.same_owner(b),
            _ => false,
        }
    }

    pub(super) fn same_value(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Bytes(a), Self::Bytes(b)) => a.same(b),
            _ => self.same_owner(other),
        }
    }
}

pub(super) fn validate_layout(info: n::ProgramInfo) -> Result<(), BootFault> {
    let layout = info.driver;
    if layout.kind == n::DriverKind::Compute
        && (layout.roots.iter().any(|&n| n > 64)
            || layout.uniform_buffers > 16
            || layout.storage_buffers > 16
            || layout.textures > 128
            || layout.images > 32
            || layout.image_start() as usize + usize::from(layout.images) * 8 > 0x800)
    {
        return Err(fault("NVN compute tables exceed C0"));
    }
    Ok(())
}

impl Banks {
    /// Admit native constant policy from the current original bank owners.
    /// Earlier ordered argument copies remain producers of writable storage.
    pub(super) fn native_constant_policy(
        &self,
        launch: Launch,
        analysis: &n::Analysis,
        caps: &nvn::GpuCaps,
    ) -> (u32, bool) {
        let patch = launch
            .driver_patch()
            .filter(|&patch| patch != (0x644, 4) || analysis.first_instance_constant);
        // shader_data buffers have uniform/storage usage. Their valid BDA is
        // nonzero and honors those memory alignments; arena offsets are 256B.
        let alignment = caps
            .limits
            .min_uniform_buffer_offset_alignment
            .max(caps.limits.min_storage_buffer_offset_alignment);
        let domain = alignment >= 4
            && alignment.is_multiple_of(4)
            && analysis.qualified_constant_bytes.is_some_and(|bytes| {
                matches!(&self.banks[1], Bank::Source { offset, len }
                    if *offset == analysis.program.constants_offset as usize
                        && *len == analysis.program.constants_bytes as usize
                        && offset.is_multiple_of(4) && *len >= bytes as usize)
            });
        // Reuse the native-use traversal that already admits the readonly mask.
        // A nonzero minimum also guarantees the published Bytes prefix: the
        // same native use rounds it up to words, or retains the whole bank for
        // indexed/unknown reads. Extra consumers only widen that prefix.
        analysis
            .native_constants
            .iter()
            .fold((0, domain), |(mask, domain), used| {
                let slot = usize::from(used.bank);
                let (readonly, covers) = match &self.banks[slot] {
                    Bank::Source { offset, len } => (
                        true,
                        offset.is_multiple_of(4) && *len >= used.minimum_bytes as usize,
                    ),
                    Bank::Bytes(bytes) if bytes.len() != 0 => (
                        slot != 0
                            || patch.is_none()
                            || (analysis.program.stage == n::Stage::Compute
                                && patch == Some((4, 12))),
                        bytes.len() >= used.minimum_bytes as usize,
                    ),
                    Bank::Empty | Bank::Guest(_) | Bank::Bytes(_) => (false, false),
                };
                (
                    mask | (u32::from(readonly) << slot),
                    domain && (used.minimum_bytes == 0 || covers),
                )
            })
    }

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
                0 => Bank::Bytes(Payload::Dense(bindings.driver(info, launch)?.into())),
                1 if info.constants_bytes != 0 => Bank::Source {
                    offset: info.constants_offset as usize,
                    len: info.constants_bytes as usize,
                },
                1 => Bank::Empty,
                2 if info.stage != n::Stage::Compute => {
                    Bank::Bytes(Payload::Dense(bindings.handles().into()))
                }
                2 => Bank::Empty,
                17 if info.stage != n::Stage::Geometry => {
                    let bytes: Vec<_> = bindings.roots[0]
                        .iter()
                        .flat_map(|word| word.to_le_bytes())
                        .collect();
                    Bank::Bytes(Payload::Dense(bytes.into()))
                }
                i => Bank::Guest(bindings.ubo[i - 3]),
            };
        }
        Ok(Self { banks })
    }

    pub(crate) fn word(
        &self,
        source: &n::Source,
        launch: Launch,
        bank: u8,
        byte: u32,
    ) -> Option<u32> {
        self.immutable_word(source, launch.driver_patch(), bank, byte)
    }

    pub(super) fn immutable_word(
        &self,
        source: &n::Source,
        patch: Option<(u64, u64)>,
        bank: u8,
        byte: u32,
    ) -> Option<u32> {
        if bank == 0
            && let Some((offset, size)) = patch
        {
            let byte = u64::from(byte);
            if byte < offset + size && offset < byte + 4 {
                return None;
            }
        }
        let bytes = match self.banks.get(usize::from(bank))? {
            Bank::Empty | Bank::Guest(_) => return None,
            Bank::Bytes(bytes) => return bytes.word(byte as usize),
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
        let words = match launch {
            Launch::Graphics(words) => words,
            Launch::MeshIndirect { .. } => [0; 6],
            Launch::GraphicsIndirect(mut words) => {
                words[0] = 0;
                words
            }
            _ => return Err(fault("compute launch supplied to NVN graphics")),
        };
        let n::DriverKind::Graphics { storage_byte } = info.driver.kind else {
            return Err(fault("invalid NVN graphics driver layout"));
        };
        let mut out = vec![0; 0x1000];
        let storage = storage_byte as usize;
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
