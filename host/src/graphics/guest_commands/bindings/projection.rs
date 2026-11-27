//! Read consumed slots from original local owners and the incoming owner.
use super::{Registers, Slot, Stage, Value};
use crate::{
    fault::BootFault,
    graphics::{
        fault,
        guest_shaders::{BindingRead, BindingTable, BufferOwners, Range, TableSources},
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
    fn table_sources(&self, table: BindingTable, consumed: u128) -> TableSources<'_> {
        let written = |registers: &Registers| {
            registers.patch.writes[self.stage]
                .as_ref()
                .map_or(0, |mask| {
                    crate::graphics::guest_shaders::table_mask(table, mask.words())
                })
        };
        let local = consumed & written(self.local);
        let inherited = consumed & !local & written(self.incoming);
        let local_stage = &self.local.stages[self.stage];
        let incoming_stage = &self.incoming.stages[self.stage];
        let deferred = matches!(
            table,
            BindingTable::Image | BindingTable::Texture | BindingTable::Sampler
        ) && ((local != 0 && local_stage.deferred.is_some())
            || (inherited != 0 && incoming_stage.deferred.is_some()));
        TableSources::new(
            table,
            (local, &local_stage.bindings),
            (inherited, &incoming_stage.bindings),
            deferred,
        )
    }

    fn deferred_words(
        &self,
        table: BindingTable,
        count: u8,
        masks: [u128; 2],
        visit: &mut dyn FnMut(usize, u64),
    ) -> Result<(), BootFault> {
        let slot: fn(usize) -> Slot = match table {
            BindingTable::Image => Slot::Image,
            BindingTable::Texture => Slot::Texture,
            BindingTable::Sampler => Slot::Sampler,
            _ => return Ok(()),
        };
        let first = slot(0);
        let last = slot(usize::from(count) - 1);
        let [mut local, mut inherited] =
            [(self.local, masks[0]), (self.incoming, masks[1])].map(|(registers, mask)| {
                registers.stages[self.stage]
                    .deferred
                    .as_deref()
                    .filter(|_| mask != 0)
                    .into_iter()
                    .flat_map(move |symbols| symbols.range(first..=last))
                    .filter_map(move |(&key, &address)| {
                        let index = key.bit() - first.bit();
                        (mask & (1 << index) != 0).then_some((index, address))
                    })
                    .peekable()
            });
        while let Some((index, address)) = match (local.peek(), inherited.peek()) {
            (Some((a, _)), Some((b, _))) if a < b => local.next(),
            (_, Some(_)) => inherited.next(),
            _ => local.next(),
        } {
            let word = self
                .values
                .get(&address)
                .copied()
                .ok_or_else(|| fault("missing submit-time NVN handle"))?;
            visit(index, word);
        }
        Ok(())
    }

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

    fn uniform(&self, slot: usize) -> Result<Range, BootFault> {
        Ok(self.owner(Slot::Uniform(slot)).bindings.ubo[slot])
    }
    fn storage(&self, slot: usize) -> Result<Range, BootFault> {
        Ok(self.owner(Slot::Storage(slot)).bindings.ssbo[slot])
    }
    fn texture(&self, slot: usize) -> Result<u64, BootFault> {
        self.handle(Slot::Texture(slot))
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
