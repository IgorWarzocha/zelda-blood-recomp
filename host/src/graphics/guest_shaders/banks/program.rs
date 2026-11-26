//! Source-owned bindings and their native constant ABI layout.
use super::policy::{Policy, Storage};
use super::*;
mod capture;
pub(in crate::graphics::guest_shaders) use capture::CapturedBanks;

#[derive(Clone, Copy)]
pub(in crate::graphics::guest_shaders) enum Shape {
    Empty,
    Immutable(usize),
    Guest,
}

struct Run {
    input: BindingTable,
    count: u8,
}

struct PrivateBank {
    layout: Arc<nvn::constant_input::Layout>,
    runs: Box<[Run]>,
}

impl PrivateBank {
    fn new(
        len: usize,
        fields: &[(usize, BindingTable, u8, u8)],
        launch: &[usize],
        literal: Option<(usize, u32)>,
    ) -> Result<Self, BootFault> {
        let layout = nvn::constant_input::Layout::new(
            len,
            fields.iter().map(|&(at, table, count, stride)| {
                let width = match table {
                    BindingTable::Uniform | BindingTable::Storage => 12,
                    BindingTable::Root(_) => 4,
                    _ => 8,
                };
                (at, usize::from(count), usize::from(stride), width)
            }),
            literal,
            launch,
        )
        .map_err(fault)?;
        Ok(Self {
            layout,
            runs: fields
                .iter()
                .map(|&(_, input, count, _)| Run { input, count })
                .collect(),
        })
    }
}

enum Operation {
    Private(PrivateBank),
    Source { offset: usize, len: usize },
    Guest(usize),
}

pub(in crate::graphics::guest_shaders) struct Program {
    operations: Box<[(usize, Operation)]>,
    pub shapes: [Shape; n::CBUF_COUNT],
    pub policy: Policy,
    compute: bool,
    pub slots: u32,
    runs: usize,
    guest_uniforms: u128,
}

impl Program {
    pub fn new(analysis: &n::Analysis) -> Result<Self, BootFault> {
        let info = analysis.program;
        validate_layout(info)?;
        let mut operations = Vec::new();
        let mut shapes = [Shape::Empty; n::CBUF_COUNT];
        let mut seen = [false; n::CBUF_COUNT];
        for usage in &analysis.constants {
            let slot = usize::from(usage.bank);
            let installed = seen
                .get_mut(slot)
                .ok_or_else(|| fault("invalid compiler constant-bank number"))?;
            if *installed {
                continue;
            }
            *installed = true;
            let operation = match slot {
                0 => Operation::Private(driver(info)?),
                1 if info.constants_bytes != 0 => Operation::Source {
                    offset: info.constants_offset as usize,
                    len: info.constants_bytes as usize,
                },
                1 => continue,
                2 if info.stage != n::Stage::Compute => Operation::Private(handles()?),
                2 => continue,
                17 if info.stage != n::Stage::Geometry => Operation::Private(PrivateBank::new(
                    256,
                    &[(0, BindingTable::Root(0), 64, 4)],
                    &[],
                    None,
                )?),
                i => Operation::Guest(i - 3),
            };
            shapes[slot] = match &operation {
                Operation::Private(bytes) => Shape::Immutable(bytes.layout.len()),
                Operation::Source { len, .. } => Shape::Immutable(*len),
                Operation::Guest(_) => Shape::Guest,
            };
            operations.push((slot, operation));
        }
        Ok(Self {
            policy: Policy::new(analysis, |slot| match shapes[slot] {
                Shape::Immutable(len) if slot == 1 => Storage::Source {
                    offset: info.constants_offset as usize,
                    len,
                },
                Shape::Immutable(len) => Storage::Private(len),
                Shape::Guest | Shape::Empty => Storage::Mutable,
            }),
            slots: operations
                .iter()
                .fold(0, |slots, (slot, _)| slots | (1 << slot)),
            guest_uniforms: operations.iter().fold(0, |mask, (_, op)| match op {
                Operation::Guest(index) => mask | (1 << index),
                _ => mask,
            }),
            runs: operations
                .iter()
                .map(|(_, op)| match op {
                    Operation::Private(bytes) => bytes.runs.len(),
                    _ => 0,
                })
                .sum(),
            operations: operations.into_boxed_slice(),
            shapes,
            compute: info.stage == n::Stage::Compute,
        })
    }

    /// A declared global bound can borrow the exact original buffer table even
    /// when another driver field overlays part of its serialized ABI bytes.
    pub fn driver_run(&self, table: BindingTable, count: u8) -> Option<usize> {
        self.operations.iter().find_map(|(slot, op)| match op {
            Operation::Private(driver) if *slot == 0 => driver
                .runs
                .iter()
                .position(|run| run.input == table && run.count == count),
            _ => None,
        })
    }

    fn launch_words(&self, launch: Launch) -> Result<[u32; 6], BootFault> {
        if self.compute {
            return match launch {
                Launch::Compute([x, y, z]) => Ok([x, y, z, 0, 0, 0]),
                Launch::ComputeIndirect => Ok([0; 6]),
                _ => Err(fault("graphics launch supplied to NVN compute")),
            };
        }
        match launch {
            Launch::Graphics(words) => Ok(words),
            Launch::GraphicsIndirect(mut words) => {
                words[0] = 0;
                Ok(words)
            }
            Launch::MeshIndirect { .. } => Ok([0; 6]),
            _ => Err(fault("compute launch supplied to NVN graphics")),
        }
    }

    pub fn retained_bytes(&self) -> usize {
        std::mem::size_of_val(self)
            + std::mem::size_of_val(self.operations.as_ref())
            + self
                .operations
                .iter()
                .map(|(_, operation)| match operation {
                    Operation::Private(bytes) => {
                        std::mem::size_of_val(bytes.runs.as_ref()) + bytes.layout.retained_bytes()
                    }
                    _ => 0,
                })
                .sum::<usize>()
    }
}

fn driver(info: n::ProgramInfo) -> Result<PrivateBank, BootFault> {
    if info.stage == n::Stage::Compute {
        let layout = info.driver;
        let mut runs = Vec::new();
        let mut at = 16;
        for (bank, count) in layout.roots.into_iter().enumerate() {
            if count != 0 {
                runs.push((at, BindingTable::Root(bank), count, 4));
            }
            at += usize::from(count) * 4;
            at = at.div_ceil(16) * 16;
        }
        for (read, count, stride) in [
            (BindingTable::Uniform, layout.uniform_buffers, 16),
            (BindingTable::Storage, layout.storage_buffers, 16),
            (BindingTable::Texture, layout.textures, 8),
            (BindingTable::Image, layout.images, 8),
        ] {
            if count != 0 {
                runs.push((at, read, count, stride));
            }
            at += usize::from(count) * usize::from(stride);
        }
        return PrivateBank::new(0x800, &runs, &[4, 8, 12], None);
    }
    let n::DriverKind::Graphics { storage_byte } = info.driver.kind else {
        return Err(fault("invalid NVN graphics driver layout"));
    };
    let storage = storage_byte as usize;
    PrivateBank::new(
        0x1000,
        &[
            (0x210, BindingTable::Uniform, 16, 16),
            (storage, BindingTable::Storage, 16, 16),
        ],
        &[0x644, 0x648, 0x8e0, 0x8e4, 0x8e8, 0x8f0],
        Some((0x610, 2047f32.to_bits())),
    )
}

fn handles() -> Result<PrivateBank, BootFault> {
    PrivateBank::new(
        0x568,
        &[
            (0x20, BindingTable::Texture, 32, 8),
            (0x120, BindingTable::Image, 9, 8),
            (0x168, BindingTable::Sampler, 128, 8),
        ],
        &[],
        None,
    )
}
