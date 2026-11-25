//! Read consumed slots from original local owners and the incoming owner.
use super::{Registers, Slot, Stage, Value};
use crate::{
    fault::BootFault,
    graphics::{
        fault,
        guest_shaders::{BindingRead, BindingWrites, BufferOwners, Range},
    },
};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Copy)]
pub(in crate::graphics) struct BindingProjection<'a> {
    local: &'a Registers,
    incoming: &'a Registers,
    values: &'a BTreeMap<u64, u64>,
    stage: usize,
}

impl<'a> BindingProjection<'a> {
    pub(in crate::graphics::guest_commands) fn new(
        local: &'a Registers,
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
        if self.local.patch.writes[self.stage]
            .as_ref()
            .is_some_and(|written| written.contains(slot))
        {
            &self.local.stages[self.stage]
        } else {
            &self.incoming.stages[self.stage]
        }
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
    fn buffer_owners(&self, consumed: u64) -> Option<BufferOwners<'_>> {
        let written = self.local.patch.writes[self.stage]
            .as_ref()
            .map_or(0, |mask| mask.words()[0])
            & consumed;
        let mut owners = self.incoming.stages[self.stage]
            .bindings
            .inherited_buffers(consumed & !written);
        owners.local = (written != 0).then_some((written, &self.local.stages[self.stage].bindings));
        Some(owners)
    }

    fn writes(&self) -> Option<BindingWrites> {
        let word = |i: usize| {
            self.local.patch.writes[self.stage]
                .as_ref()
                .map_or(0, |mask| mask.words()[i])
                | self.incoming.patch.writes[self.stage]
                    .as_ref()
                    .map_or(0, |mask| mask.words()[i])
        };
        Some(BindingWrites {
            buffers: word(0),
            image: word(1) as u32,
            textures: u128::from(word(2)) | u128::from(word(3)) << 64,
            samplers: u128::from(word(4)) | u128::from(word(5)) << 64,
            roots: std::array::from_fn(|i| word(6 + i)),
        })
    }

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
    pub(in crate::graphics::guest_commands) fn deferred_addresses(
        &self,
    ) -> impl Iterator<Item = u64> + '_ {
        // Registers::merge already removed every shadowed symbol while
        // composing the immutable local. Membership has no observation side
        // effects and all missing symbols fault at the original Inputs step.
        self.stages
            .iter()
            .filter_map(|stage| stage.deferred.as_ref())
            .flat_map(|symbols| symbols.values().copied())
    }
}
