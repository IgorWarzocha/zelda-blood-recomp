//! Read consumed slots from original local owners and the incoming owner.
use super::{Registers, Slot, Stage, Value};
use crate::{
    fault::BootFault,
    graphics::{
        fault,
        guest_commands::list::LocalOwners,
        guest_shaders::{BindingRead, BindingTable, DeferredHandles, Range, TableSources},
    },
};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Copy)]
pub(in crate::graphics) struct BindingProjection<'a> {
    local: &'a LocalOwners,
    incoming: &'a Registers,
    values: &'a BTreeMap<u64, u64>,
    stage: usize,
}

impl<'a> BindingProjection<'a> {
    pub(in crate::graphics::guest_commands) fn new(
        local: &'a LocalOwners,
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
        if self.local.stage_writes() & (1u8 << self.stage) != 0 {
            for layer in self.local.layers() {
                let registers = layer.registers.as_ref();
                if registers.patch.writes[self.stage]
                    .as_ref()
                    .is_some_and(|written| written.contains(slot))
                {
                    return &registers.stages[self.stage];
                }
            }
        }
        &self.incoming.stages[self.stage]
    }

    fn visit_table(
        &self,
        table: BindingTable,
        mut remaining: u128,
        sparse: bool,
        mut visit: impl FnMut(u128, &'a Stage),
    ) {
        if remaining == 0 {
            return;
        }
        let written = |registers: &Registers| {
            registers.patch.writes[self.stage]
                .as_ref()
                .map_or(0, |mask| table.mask(mask.words()))
        };
        if self.local.stage_writes() & (1u8 << self.stage) != 0 {
            for layer in self.local.layers() {
                let registers = &layer.registers;
                let selected = remaining & written(registers);
                if selected != 0 {
                    visit(selected, &registers.stages[self.stage]);
                    remaining &= !selected;
                }
                if remaining == 0 {
                    return;
                }
            }
        }
        if sparse {
            remaining &= written(self.incoming);
        }
        if remaining != 0 {
            visit(remaining, &self.incoming.stages[self.stage]);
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
    fn table_sources(&self, table: BindingTable, consumed: u128, sparse: bool) -> TableSources<'_> {
        let deferred_bit = Stage::binding_table_bit(table);
        let mut sources = TableSources::with_values(self.values);
        self.visit_table(table, consumed, sparse, |mask, stage| {
            let deferred = (deferred_bit != 0 && stage.has_deferred(deferred_bit))
                .then_some(stage as &dyn DeferredHandles);
            sources.push(table, mask, &stage.bindings, deferred);
        });
        sources
    }

    fn sparse_tables(&self) -> bool {
        true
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
