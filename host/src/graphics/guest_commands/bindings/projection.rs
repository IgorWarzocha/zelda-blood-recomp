//! Read consumed slots from original local owners and the incoming owner.
use super::{Registers, Slot, Stage, Value};
use crate::graphics::guest_commands::list::Context;
use crate::{
    fault::BootFault,
    graphics::{
        fault,
        guest_shaders::{BindingRead, Range},
    },
};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Copy)]
pub(in crate::graphics) struct BindingProjection<'a> {
    local: &'a [Context],
    incoming: &'a Registers,
    values: &'a BTreeMap<u64, u64>,
    stage: usize,
}

impl<'a> BindingProjection<'a> {
    pub(in crate::graphics::guest_commands) fn new(
        local: &'a [Context],
        incoming: &'a Registers,
        values: &'a BTreeMap<u64, u64>,
        stage: usize,
    ) -> Self {
        Self {
            local,
            incoming,
            values,
            stage,
        }
    }

    fn owner(&self, slot: Slot) -> &'a Stage {
        self.local
            .iter()
            .rev()
            .map(|patch| &patch.registers)
            .find(|owner| {
                owner.patch.writes[self.stage]
                    .as_ref()
                    .is_some_and(|writes| writes.contains(slot))
            })
            .map_or(&self.incoming.stages[self.stage], |owner| {
                &owner.stages[self.stage]
            })
    }

    pub(in crate::graphics::guest_commands) fn source(
        &self,
    ) -> Option<&'a Arc<shader::native::Source>> {
        self.owner(Slot::Program).source.as_ref()
    }

    fn handle(&self, slot: Slot) -> Result<u64, BootFault> {
        match self.owner(slot).value(slot) {
            Value::Handle(value) => Ok(value),
            Value::Deferred(address) => self
                .values
                .get(&address)
                .copied()
                .ok_or_else(|| fault("missing submit-time NVN handle")),
            _ => unreachable!("typed descriptor binding"),
        }
    }
}

impl BindingRead for BindingProjection<'_> {
    fn uniform(&self, slot: usize) -> Result<Range, BootFault> {
        Ok(self.owner(Slot::Uniform(slot)).bindings.ubo[slot])
    }
    fn storage(&self, slot: usize) -> Result<Range, BootFault> {
        Ok(self.owner(Slot::Storage(slot)).bindings.ssbo[slot])
    }
    fn texture(&self, slot: usize) -> Result<u64, BootFault> {
        self.handle(Slot::Texture(slot))
    }
    fn sampler(&self, slot: usize) -> Result<u64, BootFault> {
        self.handle(Slot::Sampler(slot))
    }
    fn image(&self, slot: usize) -> Result<u64, BootFault> {
        self.handle(Slot::Image(slot))
    }
    fn root(&self, bank: usize, word: usize) -> Result<u32, BootFault> {
        Ok(self.owner(Slot::Constant(bank, word)).bindings.roots[bank][word])
    }
}

/// Compile the final explicit writes once; queue-state publication runs only
/// those instructions, without rewalking masks or merging transient Contexts.
pub(in crate::graphics::guest_commands) struct OutputBindings {
    local: Arc<Registers>,
    writes: Box<[(usize, Slot)]>,
}

impl OutputBindings {
    pub(in crate::graphics::guest_commands) fn new(local: Arc<Registers>) -> Self {
        let writes = local
            .patch
            .writes
            .iter()
            .enumerate()
            .flat_map(|(stage, mask)| {
                mask.iter()
                    .flat_map(move |mask| mask.slots().map(move |slot| (stage, slot)))
            })
            .collect();
        Self { local, writes }
    }

    pub(in crate::graphics::guest_commands) fn apply(
        &self,
        incoming: &Arc<Registers>,
        values: &BTreeMap<u64, u64>,
    ) -> Result<Arc<Registers>, BootFault> {
        let mut out = incoming.clone();
        for &(stage, slot) in &self.writes {
            let value = match self.local.stages[stage].value(slot) {
                Value::Deferred(address) => Value::Handle(
                    *values
                        .get(&address)
                        .ok_or_else(|| fault("missing submit-time NVN handle"))?,
                ),
                value => value,
            };
            let written = out.patch.writes[stage]
                .as_ref()
                .is_some_and(|mask| mask.contains(slot));
            if !written || out.stages[stage].value(slot) != value {
                Arc::make_mut(&mut out).set(stage, slot, value);
            }
        }
        if let Some(pool) = &self.local.patch.texture_pool
            && incoming
                .patch
                .texture_pool
                .as_ref()
                .is_none_or(|current| current.identity() != pool.identity())
        {
            Arc::make_mut(&mut out).patch.texture_pool = Some(pool.clone());
        }
        if let Some(pool) = &self.local.patch.sampler_pool
            && incoming
                .patch
                .sampler_pool
                .as_ref()
                .is_none_or(|current| current.identity() != pool.identity())
        {
            Arc::make_mut(&mut out).patch.sampler_pool = Some(pool.clone());
        }
        Ok(out)
    }
}

impl Registers {
    /// Check only symbols selected by the original overlay. A later explicit
    /// write masks an earlier deferred value, even if that value is unavailable.
    pub(in crate::graphics::guest_commands) fn deferred_projection_addresses(
        owners: &[Context],
    ) -> Vec<u64> {
        let mut addresses = Vec::new();
        for (index, owner) in owners.iter().enumerate() {
            for (stage, values) in owner.registers.stages.iter().enumerate() {
                for (slot, address) in values.deferred.iter().flat_map(|symbols| symbols.iter()) {
                    if !owners[index + 1..].iter().any(|later| {
                        later.registers.patch.writes[stage]
                            .as_ref()
                            .is_some_and(|writes| writes.contains(*slot))
                    }) {
                        addresses.push(*address);
                    }
                }
            }
        }
        addresses
    }
}
