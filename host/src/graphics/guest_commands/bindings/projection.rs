//! Read consumed slots from original local owners and the incoming owner.
use super::{Registers, Slot, Stage};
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
    has_local_writes: bool,
}

impl<'a> BindingProjection<'a> {
    #[inline]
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
            has_local_writes: local.stage_writes() & (1u8 << stage) != 0,
        }
    }

    #[inline]
    fn owner(&self, slot: Slot) -> &'a Stage {
        if self.has_local_writes {
            let stage = self.stage;
            for layer in self.local.layers() {
                let registers = layer.registers.as_ref();
                if let Some(written) = &registers.patch.writes[stage]
                    && written.contains(slot)
                {
                    return registers.stages[stage].as_ref();
                }
            }
        }
        self.incoming.stages[self.stage].as_ref()
    }

    #[inline]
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
        let stage = self.stage;
        if self.has_local_writes {
            for layer in self.local.layers() {
                let registers = &layer.registers;
                let mask = registers.patch.writes[stage]
                    .as_ref()
                    .map_or(0, |m| table.mask(m.words()));
                let selected = remaining & mask;
                if selected != 0 {
                    visit(selected, registers.stages[stage].as_ref());
                    remaining &= !selected;
                    if remaining == 0 {
                        return;
                    }
                }
            }
        }
        if sparse {
            remaining &= self.incoming.patch.writes[stage]
                .as_ref()
                .map_or(0, |m| table.mask(m.words()));
        }
        if remaining != 0 {
            visit(remaining, self.incoming.stages[stage].as_ref());
        }
    }

    pub(in crate::graphics::guest_commands) fn source(
        &self,
    ) -> Option<&'a Arc<shader::native::Source>> {
        self.owner(Slot::Program).source.as_ref()
    }

    fn handle(&self, slot: Slot) -> Result<u64, BootFault> {
        let stage = self.owner(slot);
        if stage.deferred_tables & Stage::table_bit(slot) != 0
            && let Some(&address) = stage.deferred.as_ref().and_then(|s| s.get(&slot))
        {
            return self
                .values
                .get(&address)
                .copied()
                .ok_or_else(|| fault("missing submit-time NVN handle"));
        }
        Ok(match slot {
            Slot::Texture(i) => stage.bindings.textures[i],
            Slot::Sampler(i) => stage.bindings.samplers[i],
            Slot::Image(i) => stage.bindings.images[i],
            _ => unreachable!("typed descriptor binding"),
        })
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

/// Retain the list's final explicit binding patch; queue-state publication
/// applies only modified stages/tables in batch without per-slot replay.
pub(in crate::graphics::guest_commands) struct OutputBindings {
    local: Arc<Registers>,
    has_deferred: bool,
}

impl OutputBindings {
    pub(in crate::graphics::guest_commands) fn new(local: Arc<Registers>) -> Self {
        let has_deferred = local.stages.iter().any(|stage| stage.deferred_tables != 0);
        Self {
            local,
            has_deferred,
        }
    }

    pub(in crate::graphics::guest_commands) fn apply(
        &self,
        incoming: &Arc<Registers>,
        values: &BTreeMap<u64, u64>,
    ) -> Result<Arc<Registers>, BootFault> {
        if !self.has_deferred
            && (Arc::ptr_eq(&self.local, incoming) || incoming.covers(&self.local))
        {
            return Ok(incoming.clone());
        }
        let mut out = (**incoming).clone();
        out.merge(&self.local);
        if self.has_deferred {
            for stage in 0..8 {
                if self.local.stages[stage].deferred_tables != 0
                    && let Some(symbols) = &self.local.stages[stage].deferred
                {
                    for (&slot, address) in symbols.iter() {
                        let handle = *values
                            .get(address)
                            .ok_or_else(|| fault("missing submit-time NVN handle"))?;
                        out.set_handle(stage, slot, handle);
                    }
                }
            }
        }
        Ok(Arc::new(out))
    }
}
