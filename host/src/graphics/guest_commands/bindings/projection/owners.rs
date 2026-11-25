//! Direct routes to original register owners; no binding values are copied.
use super::super::{Registers, Slot};
use crate::graphics::guest_commands::list::Context;
use std::sync::{Arc, OnceLock};

enum Word {
    Uniform(usize),
    Pair { mask: u64, yes: usize, no: usize },
    Dense(Box<[usize; 64]>),
}

impl Default for Word {
    fn default() -> Self {
        Self::Uniform(0)
    }
}

impl Word {
    fn owner(&self, bit: usize) -> usize {
        match self {
            Self::Uniform(owner) => *owner,
            Self::Pair { mask, yes, no } => {
                if mask & (1 << bit) != 0 {
                    *yes
                } else {
                    *no
                }
            }
            Self::Dense(owners) => owners[bit],
        }
    }

    fn overlay(&mut self, mask: u64, owner: usize) {
        if mask == 0 {
            return;
        }
        if mask == u64::MAX {
            *self = Self::Uniform(owner);
            return;
        }
        let remaining = match self {
            Self::Uniform(prior) => Some(*prior),
            Self::Pair {
                mask: prior,
                yes,
                no,
            } => {
                if *prior & !mask == 0 {
                    Some(*no)
                } else if !*prior & !mask == 0 {
                    Some(*yes)
                } else {
                    None
                }
            }
            Self::Dense(_) => None,
        };
        if let Some(prior) = remaining {
            *self = Self::Pair {
                mask,
                yes: owner,
                no: prior,
            };
            return;
        }
        let mut owners = std::array::from_fn(|bit| self.owner(bit));
        let mut remaining = mask;
        while remaining != 0 {
            let bit = remaining.trailing_zeros() as usize;
            remaining &= remaining - 1;
            owners[bit] = owner;
        }
        // Return to the compact representation when an overlay removes the
        // third original owner. Typical partial words need no leaf allocation.
        let first = owners[0];
        let other = owners.iter().copied().find(|value| *value != first);
        *self = match other {
            None => Self::Uniform(first),
            Some(other)
                if owners
                    .iter()
                    .all(|value| *value == first || *value == other) =>
            {
                let mask = owners.iter().enumerate().fold(0, |bits, (i, value)| {
                    bits | (u64::from(*value == first) << i)
                });
                Self::Pair {
                    mask,
                    yes: first,
                    no: other,
                }
            }
            Some(_) => Self::Dense(Box::new(owners)),
        };
    }
}

#[derive(Default)]
pub(super) struct StageOwners {
    words: [Word; 14],
    written: [u64; 14],
    buffer_route: OnceLock<Arc<()>>,
}

impl StageOwners {
    fn new(local: &[Context], stage: usize) -> Self {
        let mut result = Self::default();
        for (index, patch) in local.iter().enumerate() {
            let Some(mask) = &patch.registers.patch.writes[stage] else {
                continue;
            };
            for ((word, written), bits) in result
                .words
                .iter_mut()
                .zip(&mut result.written)
                .zip(mask.words())
            {
                word.overlay(*bits, index + 1);
                *written |= *bits;
            }
        }
        result
    }

    pub(super) fn owner(&self, slot: Slot) -> Option<usize> {
        let bit = slot.bit();
        self.words[bit / 64].owner(bit % 64).checked_sub(1)
    }

    pub(super) fn buffer_routes(&self, consumed: u64) -> (Option<&Arc<()>>, u64) {
        let written = self.written[0];
        let local =
            (written & consumed != 0).then(|| self.buffer_route.get_or_init(|| Arc::new(())));
        (local, consumed & !written)
    }

    pub(super) fn written(
        &self,
        incoming: Option<&crate::graphics::guest_commands::bindings::Mask>,
    ) -> crate::graphics::guest_shaders::BindingWrites {
        let word = |i: usize| self.written[i] | incoming.map_or(0, |mask| mask.words()[i]);
        crate::graphics::guest_shaders::BindingWrites {
            buffers: word(0),
            image: word(1) as u32,
            textures: u128::from(word(2)) | u128::from(word(3)) << 64,
            samplers: u128::from(word(4)) | u128::from(word(5)) << 64,
            roots: std::array::from_fn(|i| word(6 + i)),
        }
    }
}

/// A route is inseparable from its original local owners. Zero denotes the
/// incoming stage; n + 1 selects original patch n. Build only consumed stages:
/// Samples-only prefixes and unused shader stages allocate no selector pages.
#[derive(Default)]
pub(in crate::graphics::guest_commands) struct BindingOwners {
    pub(super) local: Arc<[Context]>,
    stages: [OnceLock<Box<StageOwners>>; 8],
    programs: OnceLock<[usize; 8]>,
    textures: OnceLock<Option<usize>>,
    samplers: OnceLock<Option<usize>>,
}

impl BindingOwners {
    pub(in crate::graphics::guest_commands) fn new(local: Arc<[Context]>) -> Self {
        Self {
            local,
            stages: std::array::from_fn(|_| OnceLock::new()),
            programs: OnceLock::new(),
            textures: OnceLock::new(),
            samplers: OnceLock::new(),
        }
    }

    /// Program probes select only that original slot. In particular, checking
    /// whether an unused stage exists must not build its full binding routes.
    pub(in crate::graphics::guest_commands) fn source<'a>(
        &'a self,
        incoming: &'a Registers,
        stage: usize,
    ) -> Option<&'a Arc<shader::native::Source>> {
        let programs = self.programs.get_or_init(|| {
            std::array::from_fn(|stage| {
                self.local
                    .iter()
                    .rposition(|patch| {
                        patch.registers.patch.writes[stage]
                            .as_ref()
                            .is_some_and(|mask| mask.contains(Slot::Program))
                    })
                    .map_or(0, |index| index + 1)
            })
        });
        let registers = match programs[stage] {
            0 => incoming,
            owner => &self.local[owner - 1].registers,
        };
        registers.stages[stage].source.as_ref()
    }

    pub(super) fn stage(&self, stage: usize) -> &StageOwners {
        self.stages[stage].get_or_init(|| Box::new(StageOwners::new(&self.local, stage)))
    }

    pub(in crate::graphics::guest_commands) fn texture_owner(&self) -> Option<usize> {
        *self.textures.get_or_init(|| {
            self.local
                .iter()
                .rposition(|patch| patch.registers.patch.texture_pool.is_some())
        })
    }

    pub(in crate::graphics::guest_commands) fn sampler_owner(&self) -> Option<usize> {
        *self.samplers.get_or_init(|| {
            self.local
                .iter()
                .rposition(|patch| patch.registers.patch.sampler_pool.is_some())
        })
    }
}
