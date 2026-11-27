//! Source-owned bindings and their native constant ABI layout.
use super::policy::{Policy, Storage};
use super::*;
mod operands;
use operands::Declaration;
pub(in crate::graphics::guest_shaders) use operands::RegisterBank;

#[derive(Clone, Copy)]
pub(in crate::graphics::guest_shaders) enum Shape {
    Empty,
    Immutable(usize),
    Guest,
}

enum Operation {
    Registers(Arc<Declaration>),
    Source { offset: usize, len: usize },
    Guest(usize),
}

pub(in crate::graphics::guest_shaders) struct Program {
    operations: Box<[(usize, Operation)]>,
    pub shapes: [Shape; n::CBUF_COUNT],
    pub policy: Policy,
    compute: bool,
    pub slots: u32,
    uniform_mask: u64,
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
            let operation = if let Some(layout) = n::PrivateBankLayout::new(info, slot) {
                Operation::Registers(Declaration::new(
                    layout,
                    analysis.operand_layout.ranges(slot),
                ))
            } else {
                match slot {
                    1 if info.constants_bytes != 0 => Operation::Source {
                        offset: info.constants_offset as usize,
                        len: info.constants_bytes as usize,
                    },
                    1 | 2 => continue,
                    0 | 17 if slot == 0 || info.stage != n::Stage::Geometry => {
                        return Err(fault("invalid NVN private bank layout"));
                    }
                    i => Operation::Guest(i - 3),
                }
            };
            shapes[slot] = match &operation {
                Operation::Registers(declaration) => Shape::Immutable(declaration.layout.len()),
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
            uniform_mask: operations
                .iter()
                .filter_map(|(_, op)| match op {
                    Operation::Guest(i) => Some(BufferOwners::uniform_bit(*i)),
                    _ => None,
                })
                .fold(0, |mask, bit| mask | bit),
            slots: operations
                .iter()
                .fold(0, |slots, (slot, _)| slots | (1 << slot)),
            operations: operations.into_boxed_slice(),
            shapes,
            compute: info.stage == n::Stage::Compute,
        })
    }

    /// A declared global bound can borrow the exact original buffer table even
    /// when another driver field overlays part of its serialized ABI bytes.
    pub fn driver_run(&self, table: BindingTable, count: u8) -> Option<usize> {
        self.operations.iter().find_map(|(slot, op)| match op {
            Operation::Registers(driver) if *slot == 0 => driver
                .layout
                .runs()
                .iter()
                .position(|run| run.table == table && run.count == usize::from(count)),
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
                    Operation::Registers(d) => d.retained_bytes(),
                    _ => 0,
                })
                .sum::<usize>()
    }
}

impl Program {
    pub fn select(
        &self,
        current: &mut Option<Arc<Banks>>,
        uniforms: &mut Option<BufferProof>,
        input: &dyn BindingRead,
        launch: Launch,
    ) -> Result<(Arc<Banks>, u32), BootFault> {
        let owners = (self.uniform_mask != 0)
            .then(|| input.buffer_owners(self.uniform_mask))
            .flatten();
        let same_uniforms = current.is_some()
            && owners
                .zip(uniforms.as_ref())
                .is_some_and(|(owners, proof)| owners.matches(proof));
        let mut changed = None;
        let mut mask = 0;
        for &(slot, ref operation) in &self.operations {
            let previous = current.as_deref().map(|b| &b.banks[slot]);
            let bank = match operation {
                Operation::Source { .. } if previous.is_some() => continue,
                Operation::Source { offset, len } => Bank::Source {
                    offset: *offset,
                    len: *len,
                },
                Operation::Guest(_) if same_uniforms => continue,
                Operation::Guest(index) => Bank::Guest(input.uniform(*index)?),
                Operation::Registers(declaration) => {
                    let prior = match previous {
                        Some(Bank::Registers(r)) => Some(r),
                        _ => None,
                    };
                    let words = if slot == 0 {
                        self.launch_words(launch)?
                    } else {
                        [0; 6]
                    };
                    let Some(registers) = declaration.select(input, words, prior)? else {
                        continue;
                    };
                    Bank::Registers(registers)
                }
            };
            if previous.is_some_and(|p| p.same_owner(&bank)) {
                continue;
            }
            changed
                .get_or_insert_with(|| current.as_deref().cloned().unwrap_or_else(empty))
                .banks[slot] = bank;
            mask |= 1 << slot;
        }
        if !same_uniforms {
            *uniforms = owners.map(|o| o.retain());
        }
        if let Some(next) = changed {
            *current = Some(Arc::new(next));
        }
        Ok((
            current.get_or_insert_with(|| Arc::new(empty())).clone(),
            mask,
        ))
    }
}

fn empty() -> Banks {
    Banks {
        banks: std::array::from_fn(|_| Bank::Empty),
    }
}
