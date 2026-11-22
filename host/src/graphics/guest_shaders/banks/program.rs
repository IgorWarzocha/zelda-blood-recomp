//! Source-owned bank layout. Capture writes only invocation values at compiled offsets.
use super::*;

#[derive(Clone, Copy)]
pub(in crate::graphics::guest_shaders) enum Shape {
    Empty,
    Immutable(usize),
    Guest,
}

#[derive(Clone, Copy)]
enum Input {
    Uniform,
    Storage,
    Texture,
    Sampler,
    Image,
    Root(usize),
}

struct Run {
    at: usize,
    input: Input,
    count: u8,
    stride: u8,
}

impl Run {
    const fn new(at: usize, input: Input, count: u8, stride: u8) -> Self {
        Self {
            at,
            input,
            count,
            stride,
        }
    }

    fn write(
        &self,
        out: &mut Output,
        input: &dyn BindingRead,
        written: Option<BindingWrites>,
    ) -> Result<(), BootFault> {
        let active = written.map_or(u128::MAX, |written| match self.input {
            Input::Uniform => u128::from(written.buffers >> 1),
            Input::Storage => u128::from(written.buffers >> 19),
            Input::Texture => written.textures,
            Input::Sampler => written.samplers,
            Input::Image => u128::from(written.image),
            Input::Root(bank) => u128::from(written.roots[bank]),
        });
        let mut active = active & (u128::MAX >> (128 - self.count));
        while active != 0 {
            let i = active.trailing_zeros() as usize;
            active &= active - 1;
            let at = self.at + i * usize::from(self.stride);
            match self.input {
                Input::Uniform => out.range(at, input.uniform(i)?)?,
                Input::Storage => out.range(at, input.storage(i)?)?,
                Input::Texture => out.long(at, input.texture(i)?),
                Input::Sampler => out.long(at, input.sampler(i)?),
                Input::Image => out.long(at, input.image(i)?),
                Input::Root(bank) => out.word(at, input.root(bank, i)?),
            }
        }
        Ok(())
    }
}

struct Bytes {
    len: usize,
    runs: Box<[Run]>,
    launch: &'static [usize],
    driver_literal: bool,
    sparse: bool,
}

enum Output {
    Dense(Vec<u8>),
    Sparse(Vec<(u16, u32)>),
}

impl Output {
    fn word(&mut self, at: usize, value: u32) {
        match self {
            Self::Dense(bytes) => word(bytes, at, value),
            Self::Sparse(words) if value != 0 => words.push((at as u16, value)),
            Self::Sparse(_) => {}
        }
    }

    fn long(&mut self, at: usize, value: u64) {
        self.word(at, value as u32);
        self.word(at + 4, (value >> 32) as u32);
    }

    fn range(&mut self, at: usize, value: Range) -> Result<(), BootFault> {
        let size =
            u32::try_from(value.size).map_err(|_| fault("NVN binding size exceeds driver ABI"))?;
        self.long(at, value.address);
        self.word(at + 8, size);
        Ok(())
    }

    fn finish(self, len: usize) -> Payload {
        match self {
            Self::Dense(bytes) => Payload::Dense(bytes.into()),
            Self::Sparse(words) => Payload::Sparse(Arc::new(Patch::new(len, words))),
        }
    }
}
enum Operation {
    Bytes(Bytes),
    Source { offset: usize, len: usize },
    Guest(usize),
}

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct SparseWrites {
    pub banks: u64,
    pub dense_bytes: u64,
    pub words: u64,
}

pub(in crate::graphics::guest_shaders) struct Program {
    operations: Box<[(usize, Operation)]>,
    pub shapes: [Shape; n::CBUF_COUNT],
    compute: bool,
    packet: PacketPlan,
}

/// Byte offsets of all inline banks, independent of the current values and
/// mappings. Indexed direct draws never replace an inline bank with scratch.
#[derive(Clone, Copy)]
pub(in crate::graphics::guest_shaders) struct PacketPlan {
    pub slots: u32,
    pub inline_at: [u16; n::CBUF_COUNT],
    pub inline_end: usize,
}

impl PacketPlan {
    fn new(operations: &[(usize, Operation)]) -> Self {
        let mut plan = Self {
            slots: 0,
            inline_at: [0; n::CBUF_COUNT],
            inline_end: n::ROOT_WORDS * 4,
        };
        for &(slot, _) in operations {
            plan.slots |= 1 << slot;
        }
        // Resident packets visit banks in bank ordinal order, regardless of
        // the source encounter order used for ordered binding errors.
        for slot in 0..n::CBUF_COUNT {
            if let Some((_, Operation::Bytes(bytes))) =
                operations.iter().find(|(bank, _)| *bank == slot)
            {
                let at = plan.inline_end.next_multiple_of(16);
                plan.inline_at[slot] = u16::try_from(at).expect("bounded NVN constant bank layout");
                plan.inline_end = at + bytes.len;
            }
        }
        plan
    }
}

impl Program {
    pub fn new(info: n::ProgramInfo, uses: &[n::ConstantUse]) -> Result<Self, BootFault> {
        validate_layout(info)?;
        let mut operations = Vec::new();
        let mut shapes = [Shape::Empty; n::CBUF_COUNT];
        let mut seen = [false; n::CBUF_COUNT];
        for usage in uses {
            let slot = usize::from(usage.bank);
            let installed = seen
                .get_mut(slot)
                .ok_or_else(|| fault("invalid compiler constant-bank number"))?;
            if *installed {
                continue;
            }
            *installed = true;
            let operation = match slot {
                0 => Operation::Bytes(driver(info)?),
                1 if info.constants_bytes != 0 => Operation::Source {
                    offset: info.constants_offset as usize,
                    len: info.constants_bytes as usize,
                },
                1 => continue,
                2 if info.stage != n::Stage::Compute => Operation::Bytes(handles()),
                2 => continue,
                17 if info.stage != n::Stage::Geometry => Operation::Bytes(Bytes {
                    len: 256,
                    runs: Box::new([Run::new(0, Input::Root(0), 64, 4)]),
                    launch: &[],
                    driver_literal: false,
                    sparse: true,
                }),
                i => Operation::Guest(i - 3),
            };
            shapes[slot] = match &operation {
                Operation::Bytes(bytes) => Shape::Immutable(bytes.len),
                Operation::Source { len, .. } => Shape::Immutable(*len),
                Operation::Guest(_) => Shape::Guest,
            };
            operations.push((slot, operation));
        }
        Ok(Self {
            packet: PacketPlan::new(&operations),
            operations: operations.into_boxed_slice(),
            shapes,
            compute: info.stage == n::Stage::Compute,
        })
    }

    pub fn packet_plan(&self) -> PacketPlan {
        self.packet
    }

    pub fn capture(
        &self,
        input: &dyn BindingRead,
        launch: Launch,
        sparse: bool,
    ) -> Result<(Banks, SparseWrites), BootFault> {
        let mut banks = std::array::from_fn(|_| Bank::Empty);
        let written = input.writes();
        let mut sparse_writes = SparseWrites::default();
        for (slot, operation) in &self.operations {
            banks[*slot] = match operation {
                Operation::Guest(i) => Bank::Guest(input.uniform(*i)?),
                Operation::Source { offset, len } => Bank::Source {
                    offset: *offset,
                    len: *len,
                },
                Operation::Bytes(bytes) => {
                    let launch = if *slot == 0 {
                        self.launch_words(launch)?
                    } else {
                        [0; 6]
                    };
                    let mut out = if sparse && bytes.sparse && written.is_some() {
                        Output::Sparse(Vec::new())
                    } else {
                        Output::Dense(vec![0; bytes.len])
                    };
                    for run in &bytes.runs {
                        run.write(&mut out, input, if bytes.sparse { written } else { None })?;
                    }
                    if bytes.driver_literal {
                        out.word(0x610, 2047f32.to_bits());
                    }
                    for (&at, value) in bytes.launch.iter().zip(launch) {
                        out.word(at, value);
                    }
                    if let Output::Sparse(words) = &out {
                        sparse_writes.banks += 1;
                        sparse_writes.dense_bytes += bytes.len as u64;
                        sparse_writes.words += words.len() as u64;
                    }
                    Bank::Bytes(out.finish(bytes.len))
                }
            };
        }
        Ok((Banks { banks }, sparse_writes))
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
                    Operation::Bytes(bytes) => std::mem::size_of_val(bytes.runs.as_ref()),
                    _ => 0,
                })
                .sum::<usize>()
    }
}

fn driver(info: n::ProgramInfo) -> Result<Bytes, BootFault> {
    if info.stage == n::Stage::Compute {
        let layout = info.driver;
        let mut runs = Vec::new();
        let mut at = 16;
        for (bank, count) in layout.roots.into_iter().enumerate() {
            if count != 0 {
                runs.push(Run::new(at, Input::Root(bank), count, 4));
            }
            at += usize::from(count) * 4;
            at = at.div_ceil(16) * 16;
        }
        for (read, count, stride) in [
            (Input::Uniform, layout.uniform_buffers, 16),
            (Input::Storage, layout.storage_buffers, 16),
            (Input::Texture, layout.textures, 8),
            (Input::Image, layout.images, 8),
        ] {
            if count != 0 {
                runs.push(Run::new(at, read, count, stride));
            }
            at += usize::from(count) * usize::from(stride);
        }
        return Ok(Bytes {
            len: 0x800,
            runs: runs.into_boxed_slice(),
            launch: &[4, 8, 12],
            driver_literal: false,
            sparse: true,
        });
    }
    let n::DriverKind::Graphics { storage_byte } = info.driver.kind else {
        return Err(fault("invalid NVN graphics driver layout"));
    };
    let storage = storage_byte as usize;
    Ok(Bytes {
        len: 0x1000,
        runs: Box::new([
            Run::new(0x210, Input::Uniform, 16, 16),
            Run::new(storage, Input::Storage, 16, 16),
        ]),
        launch: &[0x644, 0x648, 0x8e0, 0x8e4, 0x8e8, 0x8f0],
        driver_literal: true,
        // A sparse patch cannot elide a zero that overwrites another bank
        // word. Keep the original dense write order for unusual layouts.
        sparse: storage.is_multiple_of(4)
            && storage + 256 <= 0x1000
            && (storage + 256 <= 0x210 || storage >= 0x310)
            && [0x610, 0x644, 0x648, 0x8e0, 0x8e4, 0x8e8, 0x8f0]
                .into_iter()
                .all(|at| at < storage || at >= storage + 256),
    })
}

fn handles() -> Bytes {
    Bytes {
        len: 0x568,
        runs: Box::new([
            Run::new(0x20, Input::Texture, 32, 8),
            Run::new(0x120, Input::Image, 9, 8),
            Run::new(0x168, Input::Sampler, 128, 8),
        ]),
        launch: &[],
        driver_literal: false,
        sparse: true,
    }
}
