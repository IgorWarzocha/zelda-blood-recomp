//! Source-owned bank layout. Build banks directly from resolved bindings at execution time.
use super::policy::Policy;
use super::*;

struct Run {
    at: usize,
    input: BindingTable,
    count: u8,
    stride: u8,
}

impl Run {
    const fn new(at: usize, input: BindingTable, count: u8, stride: u8) -> Self {
        Self {
            at,
            input,
            count,
            stride,
        }
    }

    fn write(&self, out: &mut Output, bindings: &Bindings) -> Result<(), BootFault> {
        let at = |i| self.at + i * usize::from(self.stride);
        let count = usize::from(self.count);
        match self.input {
            BindingTable::Uniform => {
                for i in 0..count {
                    out.range(at(i), bindings.ubo[i])?;
                }
            }
            BindingTable::Storage => {
                for i in 0..count {
                    out.range(at(i), bindings.ssbo[i])?;
                }
            }
            BindingTable::Root(bank) => {
                for i in 0..count {
                    out.word(at(i), bindings.roots[bank][i]);
                }
            }
            BindingTable::Texture => {
                for i in 0..count {
                    out.long(at(i), bindings.textures[i]);
                }
            }
            BindingTable::Sampler => {
                for i in 0..count {
                    out.long(at(i), bindings.samplers[i]);
                }
            }
            BindingTable::Image => {
                for i in 0..count {
                    out.long(at(i), bindings.images[i]);
                }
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
    #[inline(always)]
    fn word(&mut self, at: usize, value: u32) {
        match self {
            Self::Dense(bytes) => word(bytes, at, value),
            Self::Sparse(words) if value != 0 => words.push((at as u16, value)),
            Self::Sparse(_) => {}
        }
    }

    #[inline(always)]
    fn long(&mut self, at: usize, value: u64) {
        match self {
            Self::Dense(bytes) => {
                word(bytes, at, value as u32);
                word(bytes, at + 4, (value >> 32) as u32);
            }
            Self::Sparse(words) => {
                let lo = value as u32;
                let hi = (value >> 32) as u32;
                if lo != 0 {
                    words.push((at as u16, lo));
                }
                if hi != 0 {
                    words.push(((at + 4) as u16, hi));
                }
            }
        }
    }

    #[inline(always)]
    fn range(&mut self, at: usize, value: Range) -> Result<(), BootFault> {
        let size =
            u32::try_from(value.size).map_err(|_| fault("NVN binding size exceeds driver ABI"))?;
        match self {
            Self::Dense(bytes) => {
                word(bytes, at, value.address as u32);
                word(bytes, at + 4, (value.address >> 32) as u32);
                word(bytes, at + 8, size);
            }
            Self::Sparse(words) => {
                let lo = value.address as u32;
                let hi = (value.address >> 32) as u32;
                if lo != 0 {
                    words.push((at as u16, lo));
                }
                if hi != 0 {
                    words.push(((at + 4) as u16, hi));
                }
                if size != 0 {
                    words.push(((at + 8) as u16, size));
                }
            }
        }
        Ok(())
    }

    fn finish(self, len: usize) -> Payload {
        match self {
            Self::Dense(bytes) => Payload::Dense(bytes.into()),
            Self::Sparse(words) => Payload::from_sparse(len, words),
        }
    }
}
enum Operation {
    Bytes(Bytes),
    Source { offset: usize, len: usize },
    Guest(usize),
}

pub(in crate::graphics::guest_shaders) struct Program {
    operations: Box<[(usize, Operation)]>,
    pub policy: Policy,
    compute: bool,
    packet: PacketPlan,
    runs: usize,
    guest_uniforms: u128,
}

/// The source-owned set of admitted logical banks. Each physical component
/// publishes independently of changing invocation root words.
#[derive(Clone, Copy)]
pub(in crate::graphics::guest_shaders) struct PacketPlan {
    pub slots: u32,
}

impl PacketPlan {
    fn new(operations: &[(usize, Operation)]) -> Self {
        Self {
            slots: operations
                .iter()
                .fold(0, |slots, (slot, _)| slots | (1 << slot)),
        }
    }
}

impl Program {
    pub fn new(analysis: &n::Analysis) -> Result<Self, BootFault> {
        let info = analysis.program;
        validate_layout(info)?;
        let mut operations = Vec::new();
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
                    runs: Box::new([Run::new(0, BindingTable::Root(0), 64, 4)]),
                    launch: &[],
                    driver_literal: false,
                    sparse: true,
                }),
                i => Operation::Guest(i - 3),
            };
            operations.push((slot, operation));
        }
        Ok(Self {
            policy: Policy::new(analysis),
            packet: PacketPlan::new(&operations),
            guest_uniforms: operations.iter().fold(0, |mask, (_, op)| match op {
                Operation::Guest(index) => mask | (1 << index),
                _ => mask,
            }),
            runs: operations
                .iter()
                .map(|(_, op)| match op {
                    Operation::Bytes(bytes) => bytes.runs.len(),
                    _ => 0,
                })
                .sum(),
            operations: operations.into_boxed_slice(),
            compute: info.stage == n::Stage::Compute,
        })
    }

    pub fn packet_plan(&self) -> PacketPlan {
        self.packet
    }

    pub(in crate::graphics::guest_shaders) fn build_banks(
        &self,
        bindings: &Bindings,
        launch: Launch,
    ) -> Result<Banks, BootFault> {
        let mut banks: [Bank; n::CBUF_COUNT] = std::array::from_fn(|_| Bank::Empty);
        for &(slot, ref op) in self.operations.iter() {
            banks[slot] = match op {
                Operation::Bytes(bytes) => {
                    let launch_words = self.launch_words(launch)?;
                    let mut out = if bytes.sparse {
                        Output::Sparse(Vec::with_capacity(self.runs * 4))
                    } else {
                        Output::Dense(vec![0u8; bytes.len])
                    };
                    if bytes.sparse {
                        let mut literal_emitted = false;
                        let mut launch_cursor = 0usize;
                        let emit_before = |out: &mut Output,
                                           limit: usize,
                                           literal_emitted: &mut bool,
                                           launch_cursor: &mut usize| {
                            if bytes.driver_literal && !*literal_emitted && 0x610 < limit {
                                out.word(0x610, 2047f32.to_bits());
                                *literal_emitted = true;
                            }
                            while let Some(&at) = bytes.launch.get(*launch_cursor)
                                && at < limit
                            {
                                out.word(at, launch_words[*launch_cursor]);
                                *launch_cursor += 1;
                            }
                        };
                        for run in bytes.runs.iter() {
                            emit_before(
                                &mut out,
                                run.at,
                                &mut literal_emitted,
                                &mut launch_cursor,
                            );
                            run.write(&mut out, bindings)?;
                        }
                        emit_before(
                            &mut out,
                            usize::MAX,
                            &mut literal_emitted,
                            &mut launch_cursor,
                        );
                    } else {
                        for run in bytes.runs.iter() {
                            run.write(&mut out, bindings)?;
                        }
                        if bytes.driver_literal {
                            out.word(0x610, 2047f32.to_bits());
                        }
                        for (&at, &val) in bytes.launch.iter().zip(launch_words.iter()) {
                            out.word(at, val);
                        }
                    }
                    Bank::Bytes(out.finish(bytes.len))
                }
                Operation::Source { offset, len } => Bank::Source {
                    offset: *offset,
                    len: *len,
                },
                Operation::Guest(index) => Bank::Guest(bindings.ubo[*index]),
            };
        }
        Ok(Banks { banks })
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
}

fn driver(info: n::ProgramInfo) -> Result<Bytes, BootFault> {
    if info.stage == n::Stage::Compute {
        let layout = info.driver;
        let mut runs = Vec::new();
        let mut at = 16;
        for (bank, count) in layout.roots.into_iter().enumerate() {
            if count != 0 {
                runs.push(Run::new(at, BindingTable::Root(bank), count, 4));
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
    let mut runs = [
        Run::new(0x210, BindingTable::Uniform, 16, 16),
        Run::new(storage, BindingTable::Storage, 16, 16),
    ];
    if storage < 0x210 {
        runs.swap(0, 1);
    }
    Ok(Bytes {
        len: 0x1000,
        runs: Box::new(runs),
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
            Run::new(0x20, BindingTable::Texture, 32, 8),
            Run::new(0x120, BindingTable::Image, 9, 8),
            Run::new(0x168, BindingTable::Sampler, 128, 8),
        ]),
        launch: &[],
        driver_literal: false,
        sparse: true,
    }
}
