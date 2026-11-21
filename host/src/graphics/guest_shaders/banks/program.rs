//! Source-owned bank layout. Capture writes only invocation values at compiled offsets.
use super::*;

#[derive(Clone, Copy)]
pub(in crate::graphics::guest_shaders) enum Shape {
    Empty,
    Immutable(usize),
    Guest,
}

enum Input {
    Uniform(usize),
    Storage(usize),
    Texture(usize),
    Sampler(usize),
    Image(usize),
    Root(usize, usize),
    Launch(usize),
    Literal(u32),
}

struct Write {
    at: usize,
    input: Input,
}
struct Bytes {
    initial: Arc<[u8]>,
    writes: Box<[Write]>,
}
enum Operation {
    Bytes(Bytes),
    Source { offset: usize, len: usize },
    Guest(usize),
}

pub(in crate::graphics::guest_shaders) struct Program {
    operations: Box<[(usize, Operation)]>,
    pub shapes: [Shape; n::CBUF_COUNT],
    compute: bool,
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
                    initial: vec![0; 256].into(),
                    writes: (0..64)
                        .map(|i| Write {
                            at: i * 4,
                            input: Input::Root(0, i),
                        })
                        .collect(),
                }),
                i => Operation::Guest(i - 3),
            };
            shapes[slot] = match &operation {
                Operation::Bytes(bytes) => Shape::Immutable(bytes.initial.len()),
                Operation::Source { len, .. } => Shape::Immutable(*len),
                Operation::Guest(_) => Shape::Guest,
            };
            operations.push((slot, operation));
        }
        Ok(Self {
            operations: operations.into_boxed_slice(),
            shapes,
            compute: info.stage == n::Stage::Compute,
        })
    }

    pub fn capture(&self, input: &dyn BindingRead, launch: Launch) -> Result<Banks, BootFault> {
        let mut banks = std::array::from_fn(|_| Bank::Empty);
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
                    let mut out = bytes.initial.to_vec();
                    for Write { at, input: read } in &bytes.writes {
                        match *read {
                            Input::Uniform(i) => range(&mut out, *at, input.uniform(i)?)?,
                            Input::Storage(i) => range(&mut out, *at, input.storage(i)?)?,
                            Input::Texture(i) => long(&mut out, *at, input.texture(i)?),
                            Input::Sampler(i) => long(&mut out, *at, input.sampler(i)?),
                            Input::Image(i) => long(&mut out, *at, input.image(i)?),
                            Input::Root(bank, i) => word(&mut out, *at, input.root(bank, i)?),
                            Input::Launch(i) => word(&mut out, *at, launch[i]),
                            Input::Literal(value) => word(&mut out, *at, value),
                        }
                    }
                    Bank::Bytes(out.into())
                }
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

    pub fn retained_bytes(&self) -> usize {
        std::mem::size_of_val(self)
            + std::mem::size_of_val(self.operations.as_ref())
            + self
                .operations
                .iter()
                .map(|(_, operation)| match operation {
                    Operation::Bytes(bytes) => {
                        bytes.initial.len()
                            + 2 * std::mem::size_of::<usize>()
                            + std::mem::size_of_val(bytes.writes.as_ref())
                    }
                    _ => 0,
                })
                .sum::<usize>()
    }
}

fn driver(info: n::ProgramInfo) -> Result<Bytes, BootFault> {
    let mut writes = Vec::new();
    if info.stage == n::Stage::Compute {
        let layout = info.driver;
        for i in 0..3 {
            writes.push(Write {
                at: 4 + i * 4,
                input: Input::Launch(i),
            });
        }
        let mut at = 16;
        for (bank, count) in layout.roots.into_iter().enumerate() {
            for i in 0..usize::from(count) {
                writes.push(Write {
                    at,
                    input: Input::Root(bank, i),
                });
                at += 4;
            }
            at = at.div_ceil(16) * 16;
        }
        for i in 0..usize::from(layout.uniform_buffers) {
            writes.push(Write {
                at,
                input: Input::Uniform(i),
            });
            at += 16;
        }
        for i in 0..usize::from(layout.storage_buffers) {
            writes.push(Write {
                at,
                input: Input::Storage(i),
            });
            at += 16;
        }
        for i in 0..usize::from(layout.textures) {
            writes.push(Write {
                at,
                input: Input::Texture(i),
            });
            at += 8;
        }
        for i in 0..usize::from(layout.images) {
            writes.push(Write {
                at,
                input: Input::Image(i),
            });
            at += 8;
        }
        return Ok(Bytes {
            initial: vec![0; 0x800].into(),
            writes: writes.into_boxed_slice(),
        });
    }
    let n::DriverKind::Graphics { storage_byte } = info.driver.kind else {
        return Err(fault("invalid NVN graphics driver layout"));
    };
    for i in 0..16 {
        writes.push(Write {
            at: 0x210 + i * 16,
            input: Input::Uniform(i),
        });
    }
    for i in 0..16 {
        writes.push(Write {
            at: storage_byte as usize + i * 16,
            input: Input::Storage(i),
        });
    }
    writes.push(Write {
        at: 0x610,
        input: Input::Literal(2047f32.to_bits()),
    });
    for (i, at) in [0x644, 0x648, 0x8e0, 0x8e4, 0x8e8, 0x8f0]
        .into_iter()
        .enumerate()
    {
        writes.push(Write {
            at,
            input: Input::Launch(i),
        });
    }
    let initial = vec![0; 0x1000];
    Ok(Bytes {
        initial: initial.into(),
        writes: writes.into_boxed_slice(),
    })
}

fn handles() -> Bytes {
    let writes = (0..32)
        .map(|i| Write {
            at: 0x20 + i * 8,
            input: Input::Texture(i),
        })
        .chain((0..9).map(|i| Write {
            at: 0x120 + i * 8,
            input: Input::Image(i),
        }))
        .chain((0..128).map(|i| Write {
            at: 0x168 + i * 8,
            input: Input::Sampler(i),
        }))
        .collect();
    Bytes {
        initial: vec![0; 0x568].into(),
        writes,
    }
}
