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
    has_deferred: bool,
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
        let has_deferred = local.stages.iter().any(|stage| stage.deferred_tables != 0);
        Self {
            local,
            writes,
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
        let mut out: Option<Registers> = None;
        for &(stage, slot) in &self.writes {
            let written = incoming.patch.contains(stage, slot);
            if !self.has_deferred {
                if written && incoming.stages[stage].slot_eq(&self.local.stages[stage], slot) {
                    continue;
                }
                let value = self.local.stages[stage].value(slot);
                out.get_or_insert_with(|| (**incoming).clone())
                    .set(stage, slot, value);
                continue;
            }
            let value = match self.local.stages[stage].value(slot) {
                Value::Deferred(address) => Value::Handle(
                    *values
                        .get(&address)
                        .ok_or_else(|| fault("missing submit-time NVN handle"))?,
                ),
                value => value,
            };
            if !written || !slot_matches(&incoming.stages[stage], slot, &value) {
                out.get_or_insert_with(|| (**incoming).clone())
                    .set(stage, slot, value);
            }
        }
        if let Some(pool) = &self.local.patch.texture_pool
            && incoming
                .patch
                .texture_pool
                .as_ref()
                .is_none_or(|current| current.identity() != pool.identity())
        {
            out.get_or_insert_with(|| (**incoming).clone())
                .patch
                .texture_pool = Some(pool.clone());
        }
        if let Some(pool) = &self.local.patch.sampler_pool
            && incoming
                .patch
                .sampler_pool
                .as_ref()
                .is_none_or(|current| current.identity() != pool.identity())
        {
            out.get_or_insert_with(|| (**incoming).clone())
                .patch
                .sampler_pool = Some(pool.clone());
        }
        Ok(out.map(Arc::new).unwrap_or_else(|| incoming.clone()))
    }
}

#[inline]
fn slot_matches(stage: &Stage, slot: Slot, value: &Value) -> bool {
    if stage.deferred_tables & Stage::table_bit(slot) != 0
        && stage
            .deferred
            .as_ref()
            .is_some_and(|s| s.contains_key(&slot))
    {
        return false;
    }
    match (slot, value) {
        (Slot::Program, Value::Program(want)) => match (&stage.source, want) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        },
        (Slot::Uniform(i), Value::Buffer(want)) => stage.bindings.ubo[i] == *want,
        (Slot::Storage(i), Value::Buffer(want)) => stage.bindings.ssbo[i] == *want,
        (Slot::Image(i), Value::Handle(want)) => stage.bindings.images[i] == *want,
        (Slot::Texture(i), Value::Handle(want)) => stage.bindings.textures[i] == *want,
        (Slot::Sampler(i), Value::Handle(want)) => stage.bindings.samplers[i] == *want,
        (Slot::Constant(bank, i), Value::Word(want)) => stage.bindings.roots[bank][i] == *want,
        _ => false,
    }
}
