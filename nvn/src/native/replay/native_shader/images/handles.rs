//! Resolve handles from immutable source/queue values, never later CPU arenas.
use super::*;
use crate::native::DeviceSession;
use std::collections::HashMap;

pub(in crate::native::replay::native_shader) const MAX_HANDLES: usize = 64;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(in crate::native::replay::native_shader) enum Word {
    Known(u32),
    Finite(Arc<[u32]>),
    Unavailable,
    Opaque,
}

impl Word {
    pub(in crate::native::replay::native_shader) fn selected(mut values: Vec<u32>) -> Option<Self> {
        if values.is_empty() || values.len() > MAX_HANDLES {
            return None;
        }
        values.sort_unstable();
        values.dedup();
        Some(if values.len() == 1 {
            Self::Known(values[0])
        } else {
            Self::Finite(values.into())
        })
    }

    pub(super) fn values(&self) -> &[u32] {
        match self {
            Self::Known(value) => std::slice::from_ref(value),
            Self::Finite(values) => values,
            Self::Unavailable | Self::Opaque => &[],
        }
    }

    pub(super) fn retained_bytes(&self) -> usize {
        match self {
            Self::Finite(values) => {
                std::mem::size_of_val(values.as_ref()) + 2 * std::mem::size_of::<usize>()
            }
            _ => 0,
        }
    }
}

// Source-only operand sharing is retained with the existing compiler product.
// Every invocation still resolves each unique operand from current queued input.
pub(in crate::native::replay::native_shader) struct Recipe {
    operands: Vec<(n::ImageHandle, u32)>,
    slots: Vec<usize>,
    reported: std::sync::atomic::AtomicBool,
}

impl Recipe {
    pub(in crate::native::replay::native_shader) fn new(analysis: &n::Analysis) -> Self {
        let mut operands = Vec::new();
        let mut slots = Vec::with_capacity(analysis.images.len());
        let mut indices = HashMap::new();
        for usage in &analysis.images {
            let key = match usage.handle {
                n::ImageHandle::Constant { bank, byte } => (0, bank, byte),
                n::ImageHandle::Register { .. }
                    if analysis
                        .image_handle_sources
                        .iter()
                        .any(|fact| fact.instruction == usage.instruction) =>
                {
                    (2, 0, usage.instruction)
                }
                n::ImageHandle::Register { index, uniform } => (1, index, u32::from(uniform)),
            };
            let slot = *indices.entry(key).or_insert_with(|| {
                let slot = operands.len();
                operands.push((usage.handle, usage.instruction));
                slot
            });
            slots.push(slot);
        }
        Self {
            operands,
            slots,
            reported: Default::default(),
        }
    }
}

fn immediate(info: n::ProgramInfo, bank: u8, byte: u32) -> bool {
    bank == 1
        || (bank == 0 && info.stage == n::Stage::Compute && byte >= 16)
        || (bank == 2 && info.stage != n::Stage::Compute)
        || (bank == 17 && info.stage != n::Stage::Geometry)
}

pub(in crate::native::replay::native_shader) fn guest_constants(
    analysis: &n::Analysis,
) -> impl Iterator<Item = (u32, u8, u32)> + '_ {
    analysis.images.iter().filter_map(|usage| {
        let n::ImageHandle::Constant { bank, byte } = usage.handle else {
            return None;
        };
        ((3..=17).contains(&bank) && !immediate(analysis.program, bank, byte)).then_some((
            usage.instruction,
            bank,
            byte,
        ))
    })
}

pub(in crate::native::replay::native_shader) fn immutable_inputs(analysis: &n::Analysis) -> bool {
    analysis.image_handle_sources.is_empty()
        && analysis.images.iter().all(|usage| match usage.handle {
            n::ImageHandle::Constant { bank, byte } => immediate(analysis.program, bank, byte),
            // A register handle already requires the full typed directory. No
            // guessed register or guest-buffer value enters its compiler key.
            n::ImageHandle::Register { .. } => true,
        })
}

impl Executor {
    pub(in crate::native::replay) fn known_native_image_handles(
        &mut self,
        runtime: &DeviceSession,
        source: &n::Source,
        analysis: &n::Analysis,
    ) -> Result<Vec<Option<u32>>, Error> {
        let mut banks = Banks::new(analysis.program);
        Ok(self
            .native_image_handle_words(runtime, source, analysis, &mut banks)?
            .into_iter()
            .map(|word| match word {
                Word::Known(handle) => Some(handle),
                Word::Finite(_) | Word::Unavailable | Word::Opaque => None,
            })
            .collect())
    }

    pub(super) fn native_image_handle_words(
        &mut self,
        runtime: &DeviceSession,
        source: &n::Source,
        analysis: &n::Analysis,
        banks: &mut Banks,
    ) -> Result<Vec<Word>, Error> {
        let recovered = memory::image_handle_values(self, runtime, source, analysis, banks)?;
        let cold;
        let recipe = if let Some(plan) = self.programs.products.source_plan(&source.identity()) {
            &plan.image_handles
        } else {
            cold = Recipe::new(analysis);
            &cold
        };
        let resolved = recipe
            .operands
            .iter()
            .map(|&(handle, instruction)| {
                if let Some(Some(value)) = recovered.get(&instruction) {
                    return Ok(value.clone());
                }
                self.native_image_handle_word(
                    runtime,
                    source,
                    analysis.program,
                    handle,
                    instruction,
                    banks,
                )
            })
            .collect::<Result<Vec<_>, Error>>()?;
        if !recovered.is_empty()
            && !recipe
                .reported
                .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            let known = recovered.values().filter(|value| value.is_some()).count();
            let source: String = source
                .identity()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            eprintln!(
                "nvn: queued image handle recovery source={source} proven_sites={} resolved_sites={known} opaque_sites={}; original queued inputs and operation readonly/attachment-disjoint proof, no guest execution or physical resource grant",
                recovered.len(),
                recovered.len() - known,
            );
        }
        Ok(recipe
            .slots
            .iter()
            .map(|&slot| resolved[slot].clone())
            .collect())
    }

    pub(super) fn native_image_handle_word(
        &self,
        runtime: &DeviceSession,
        source: &n::Source,
        info: n::ProgramInfo,
        handle: n::ImageHandle,
        instruction: u32,
        banks: &mut Banks,
    ) -> Result<Word, Error> {
        let n::ImageHandle::Constant { bank, byte } = handle else {
            return Ok(Word::Opaque);
        };
        if immediate(info, bank, byte) {
            return banks
                .word(self, source, bank, byte)?
                .map(Word::Known)
                .ok_or(Error::Argument);
        }
        if !(3..=17).contains(&bank) {
            return Ok(Word::Opaque);
        }
        let range = self.active.ubos[info.stage.nvn_index()][usize::from(bank) - 3];
        if range.address == 0
            || u64::from(byte)
                .checked_add(4)
                .is_none_or(|end| end > range.size)
        {
            return Ok(Word::Unavailable);
        }
        let range = Range {
            address: range
                .address
                .checked_add(u64::from(byte))
                .ok_or(Error::Argument)?,
            size: 4,
        };
        match self.queued_cpu_bytes::<4>(runtime, range) {
            Ok(Some(bytes)) => Ok(Word::Known(u32::from_le_bytes(bytes))),
            Ok(None) => {
                diagnostics::opaque_uniform(
                    runtime,
                    source.identity(),
                    instruction,
                    bank,
                    byte,
                    range,
                );
                Ok(Word::Opaque)
            }
            Err(error) if unavailable_memory(&error) => Ok(Word::Unavailable),
            Err(error) => Err(error),
        }
    }
}
