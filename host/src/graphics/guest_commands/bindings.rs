//! Convert SDK setters to versioned stage state. The outgoing patch keeps only
//! the final write to each binding, so CallCommands never replays the setters.
use super::{BootFault, Call, fault};
use crate::graphics::guest_memory::{DescriptorPool, Resources};
use crate::graphics::guest_shaders::{self, Bindings, Range};
use shader::native::Source;
use std::collections::BTreeMap;
use std::sync::Arc;
mod projection;
pub(super) mod scalar;
mod slots;
pub(in crate::graphics) use projection::BindingProjection;
pub(in crate::graphics::guest_commands) use projection::OutputBindings;
pub(super) use slots::ComputeNeeds;
use slots::Mask;

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Slot {
    Program,
    Uniform(usize),
    Storage(usize),
    Texture(usize),
    Sampler(usize),
    Image(usize),
    Constant(usize, usize),
}

#[derive(Clone)]
enum Value {
    Program(Option<Arc<Source>>),
    Buffer(Range),
    Handle(u64),
    Deferred(u64),
    Word(u32),
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Program(Some(a)), Self::Program(Some(b))) => Arc::ptr_eq(a, b),
            (Self::Program(None), Self::Program(None)) => true,
            (Self::Buffer(a), Self::Buffer(b)) => a == b,
            (Self::Handle(a), Self::Handle(b)) => a == b,
            (Self::Deferred(a), Self::Deferred(b)) => a == b,
            (Self::Word(a), Self::Word(b)) => a == b,
            _ => false,
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Patch {
    writes: [Option<Arc<Mask>>; 8],
    pub texture_pool: Option<DescriptorPool>,
    pub sampler_pool: Option<DescriptorPool>,
}

impl Patch {
    pub(super) fn stage_writes_mask(&self) -> u8 {
        let mut mask = 0u8;
        for (stage, written) in self.writes.iter().enumerate() {
            if written.is_some() {
                mask |= 1u8 << stage;
            }
        }
        mask
    }
}

const DEFERRED_IMAGE: u8 = 1 << 0;
const DEFERRED_TEXTURE: u8 = 1 << 1;
const DEFERRED_SAMPLER: u8 = 1 << 2;

#[derive(Clone, Default)]
pub(super) struct Stage {
    deferred: Option<Arc<BTreeMap<Slot, u64>>>,
    deferred_tables: u8,
    pub source: Option<Arc<Source>>,
    pub bindings: Arc<Bindings>,
}

impl Stage {
    fn table_bit(slot: Slot) -> u8 {
        match slot {
            Slot::Image(_) => DEFERRED_IMAGE,
            Slot::Texture(_) => DEFERRED_TEXTURE,
            Slot::Sampler(_) => DEFERRED_SAMPLER,
            _ => 0,
        }
    }

    fn binding_table_bit(table: guest_shaders::BindingTable) -> u8 {
        match table {
            guest_shaders::BindingTable::Image => DEFERRED_IMAGE,
            guest_shaders::BindingTable::Texture => DEFERRED_TEXTURE,
            guest_shaders::BindingTable::Sampler => DEFERRED_SAMPLER,
            _ => 0,
        }
    }

    fn has_deferred(&self, bit: u8) -> bool {
        self.deferred_tables & bit != 0
    }

    fn refresh_deferred_bit(&mut self, slot: Slot) {
        let Some(symbols) = &self.deferred else {
            self.deferred_tables = 0;
            return;
        };
        let (bit, range) = match slot {
            Slot::Image(_) => (DEFERRED_IMAGE, Slot::Image(0)..=Slot::Image(usize::MAX)),
            Slot::Texture(_) => (DEFERRED_TEXTURE, Slot::Texture(0)..=Slot::Texture(usize::MAX)),
            Slot::Sampler(_) => (DEFERRED_SAMPLER, Slot::Sampler(0)..=Slot::Sampler(usize::MAX)),
            _ => return,
        };
        if symbols.range(range).next().is_none() {
            self.deferred_tables &= !bit;
        }
    }
}

impl guest_shaders::DeferredHandles for Stage {
    fn visit_deferred(
        &self,
        table: guest_shaders::BindingTable,
        mask: u128,
        values: &BTreeMap<u64, u64>,
        visit: &mut dyn FnMut(usize, Option<u64>),
    ) {
        let Some(symbols) = &self.deferred else {
            return;
        };
        if mask == 0 {
            return;
        }
        let slot: fn(usize) -> Slot = match table {
            guest_shaders::BindingTable::Image => Slot::Image,
            guest_shaders::BindingTable::Texture => Slot::Texture,
            guest_shaders::BindingTable::Sampler => Slot::Sampler,
            _ => return,
        };
        let first_bit = slot(0).bit();
        let min_slot = mask.trailing_zeros() as usize;
        let max_slot = 127 - mask.leading_zeros() as usize;
        for (&key, address) in symbols.range(slot(min_slot)..=slot(max_slot)) {
            let offset = key.bit() - first_bit;
            if mask & (1u128 << offset) != 0 {
                visit(offset, values.get(address).copied());
            }
        }
    }

    fn resolve_handle(
        &self,
        table: guest_shaders::BindingTable,
        index: usize,
        values: &BTreeMap<u64, u64>,
    ) -> Result<Option<u64>, BootFault> {
        let Some(symbols) = &self.deferred else {
            return Ok(None);
        };
        let slot = match table {
            guest_shaders::BindingTable::Image => Slot::Image(index),
            guest_shaders::BindingTable::Texture => Slot::Texture(index),
            guest_shaders::BindingTable::Sampler => Slot::Sampler(index),
            _ => return Ok(None),
        };
        let Some(address) = symbols.get(&slot) else {
            return Ok(None);
        };
        values
            .get(address)
            .copied()
            .map(Some)
            .ok_or_else(|| fault("missing submit-time NVN handle"))
    }
}

#[derive(Clone, Default)]
pub(super) struct Registers {
    pub stages: [Stage; 8],
    pub patch: Patch,
}

/// Original SDK resources selected before waiting for an unrelated recorder.
/// Applying this value changes only that recorder's current binding state.
pub(in crate::graphics) enum RetainedBinding {
    TexturePool(DescriptorPool),
    SamplerPool(DescriptorPool),
    Program {
        mask: u64,
        program: Option<Arc<guest_shaders::Program>>,
    },
}

impl RetainedBinding {
    pub(super) fn capture_shared(
        programs: &guest_shaders::SharedPrograms,
        descriptors: &crate::graphics::guest_memory::DescriptorObjects,
        x: &[u64],
        name: &str,
    ) -> Result<Self, BootFault> {
        Ok(match name {
            "nvnCommandBufferSetTexturePool" => Self::TexturePool(
                crate::graphics::guest_memory::lookup_descriptor_pool(descriptors, x[1], false)?,
            ),
            "nvnCommandBufferSetSamplerPool" => Self::SamplerPool(
                crate::graphics::guest_memory::lookup_descriptor_pool(descriptors, x[1], true)?,
            ),
            "nvnCommandBufferBindProgram" => {
                if x[2] & !255 != 0 {
                    return Err(fault(("invalid NVN program stage mask", x[2])));
                }
                Self::Program {
                    mask: x[2],
                    program: (x[1] != 0)
                        .then(|| guest_shaders::lookup_program(programs, x[1]))
                        .transpose()?,
                }
            }
            _ => unreachable!("resource binding operation"),
        })
    }

    pub(super) fn capture(
        shaders: &guest_shaders::State,
        resources: &Resources,
        x: &[u64],
        name: &str,
    ) -> Result<Self, BootFault> {
        Ok(match name {
            "nvnCommandBufferSetTexturePool" => {
                Self::TexturePool(resources.descriptor_pool(x[1], false)?)
            }
            "nvnCommandBufferSetSamplerPool" => {
                Self::SamplerPool(resources.descriptor_pool(x[1], true)?)
            }
            "nvnCommandBufferBindProgram" => {
                if x[2] & !255 != 0 {
                    return Err(fault(("invalid NVN program stage mask", x[2])));
                }
                Self::Program {
                    mask: x[2],
                    program: (x[1] != 0).then(|| shaders.program(x[1])).transpose()?,
                }
            }
            _ => unreachable!("resource binding operation"),
        })
    }

    pub(super) fn apply(self, registers: &mut Registers) {
        match self {
            Self::TexturePool(pool) => registers.patch.texture_pool = Some(pool),
            Self::SamplerPool(pool) => registers.patch.sampler_pool = Some(pool),
            Self::Program { mask, program } => {
                for stage in stages(mask) {
                    let source = program.as_ref().and_then(|p| p.source(stage));
                    if let Some(source) = &source {
                        source.queue_analysis();
                    }
                    registers.set(stage, Slot::Program, Value::Program(source));
                }
            }
        }
    }
}

impl Registers {
    pub fn covers(&self, other: &Self) -> bool {
        let patch = &other.patch;
        let pool = |want: &Option<DescriptorPool>, have: &Option<DescriptorPool>| {
            want.as_ref().is_none_or(|want| {
                have.as_ref()
                    .is_some_and(|have| want.identity() == have.identity())
            })
        };
        pool(&patch.texture_pool, &self.patch.texture_pool)
            && pool(&patch.sampler_pool, &self.patch.sampler_pool)
            && patch.writes.iter().enumerate().all(|(i, mask)| {
                mask.as_ref().is_none_or(|want| {
                    let have = self.patch.writes[i].as_deref().unwrap_or(&Mask::EMPTY);
                    want.without(have) == Mask::EMPTY
                        && want.equal_values(&self.stages[i], &other.stages[i])
                })
            })
    }

    fn set(&mut self, stage: usize, slot: Slot, value: Value) {
        let current = &mut self.stages[stage];
        if !matches!(value, Value::Deferred(_))
            && let Some(symbols) = &mut current.deferred
            && symbols.contains_key(&slot)
        {
            Arc::make_mut(symbols).remove(&slot);
            if symbols.is_empty() {
                current.deferred = None;
                current.deferred_tables = 0;
            } else {
                current.refresh_deferred_bit(slot);
            }
        }
        match (&value, slot) {
            (Value::Deferred(address), Slot::Texture(_) | Slot::Sampler(_) | Slot::Image(_)) => {
                Arc::make_mut(current.deferred.get_or_insert_with(Default::default))
                    .insert(slot, *address);
                current.deferred_tables |= Stage::table_bit(slot);
            }
            (Value::Program(source), Slot::Program) => current.source.clone_from(source),
            (Value::Buffer(value), Slot::Uniform(index)) => {
                if current.bindings.ubo[index] != *value {
                    Arc::make_mut(&mut current.bindings).ubo[index] = *value;
                }
            }
            (Value::Buffer(value), Slot::Storage(index)) => {
                if current.bindings.ssbo[index] != *value {
                    Arc::make_mut(&mut current.bindings).ssbo[index] = *value;
                }
            }
            (Value::Handle(value), Slot::Texture(index)) => {
                if current.bindings.textures[index] != *value {
                    Arc::make_mut(&mut current.bindings).textures[index] = *value;
                }
            }
            (Value::Handle(value), Slot::Sampler(index)) => {
                if current.bindings.samplers[index] != *value {
                    Arc::make_mut(&mut current.bindings).samplers[index] = *value;
                }
            }
            (Value::Handle(value), Slot::Image(index)) => {
                if current.bindings.images[index] != *value {
                    Arc::make_mut(&mut current.bindings).images[index] = *value;
                }
            }
            (Value::Word(value), Slot::Constant(bank, index)) => {
                if current.bindings.roots[bank][index] != *value {
                    Arc::make_mut(&mut current.bindings).roots[bank][index] = *value;
                }
            }
            _ => unreachable!("typed shader binding setter"),
        }
        let mask = self.patch.writes[stage].get_or_insert_with(Default::default);
        if !mask.contains(slot) {
            Arc::make_mut(mask).insert(slot);
        }
    }

    pub fn resolve(
        registers: &mut Arc<Self>,
        values: &BTreeMap<u64, u64>,
    ) -> Result<(), BootFault> {
        for stage in 0..8 {
            if let Some(symbols) = registers.stages[stage].deferred.clone() {
                let out = Arc::make_mut(registers);
                out.stages[stage].deferred = None;
                out.stages[stage].deferred_tables = 0;
                for (&slot, address) in symbols.iter() {
                    out.set(
                        stage,
                        slot,
                        Value::Handle(
                            *values
                                .get(address)
                                .ok_or_else(|| fault("missing submit-time NVN handle"))?,
                        ),
                    );
                }
            }
        }
        Ok(())
    }

    pub fn defer_handles(
        &mut self,
        call: &Call<'_>,
        name: &str,
        sources: &mut std::collections::BTreeSet<u64>,
    ) -> Result<(), BootFault> {
        let x = call.cpu.x;
        let stage = super::count(x[1], 7)?;
        let (slot, limit) = descriptor_slots(name);
        let first = super::count(x[2], limit)?;
        let count = super::count(x[3], limit - first)?;
        if count > 0 {
            super::add(x[4], (count * 8 - 1) as u64)?;
        }
        for index in 0..count {
            let at = x[4] + (index * 8) as u64;
            self.set(stage, slot(first + index), Value::Deferred(at));
            sources.insert(at);
        }
        Ok(())
    }

    pub fn merge(&mut self, other: &Self) {
        let patch = &other.patch;
        for (stage, mask) in patch.writes.iter().enumerate() {
            let Some(written) = mask else { continue };
            let have = self.patch.writes[stage].as_deref().unwrap_or(&Mask::EMPTY);
            if have.without(written) == Mask::EMPTY {
                self.stages[stage] = other.stages[stage].clone();
                self.patch.writes[stage] = mask.clone();
            } else {
                let unresolved = written.unresolved(&self.stages[stage], &other.stages[stage]);
                // Even an equal value can be a new explicit override of
                // inherited state. Preserve write ownership independently.
                let combined = have.union(written);
                if &combined != have {
                    self.patch.writes[stage] = Some(Arc::new(combined));
                }
                for slot in unresolved.slots() {
                    self.set(stage, slot, other.stages[stage].value(slot));
                }
            }
        }
        if let Some(pool) = &patch.texture_pool {
            self.patch.texture_pool = Some(pool.clone());
        }
        if let Some(pool) = &patch.sampler_pool {
            self.patch.sampler_pool = Some(pool.clone());
        }
    }

    pub fn record_local(&mut self, call: &Call<'_>, name: &str) -> Result<bool, BootFault> {
        let x = call.cpu.x;
        match name {
            "nvnCommandBufferBindUniformBuffers"
            | "nvnCommandBufferBindStorageBuffers"
            | "nvnCommandBufferBindUniformBuffersDeferred"
            | "nvnCommandBufferBindStorageBuffersDeferred" => {
                let stage = super::count(x[1], 7)?;
                let uniform = name.contains("Uniform");
                let limit = if uniform { 18 } else { 16 };
                let first = super::count(x[2], limit)?;
                let count = super::count(x[3], limit - first)?;
                let slot = if uniform {
                    Slot::Uniform
                } else {
                    Slot::Storage
                };
                if count != 0 {
                    for (index, row) in call.read(x[4], count * 16)?.chunks_exact(16).enumerate() {
                        let address = u64::from_le_bytes(row[..8].try_into().unwrap());
                        let size = u64::from_le_bytes(row[8..].try_into().unwrap());
                        self.set(
                            stage,
                            slot(first + index),
                            Value::Buffer(effective_buffer(address, size, uniform)?),
                        );
                    }
                }
            }
            "nvnCommandBufferBindTextures"
            | "nvnCommandBufferBindImages"
            | "nvnCommandBufferBindSeparateTextures"
            | "nvnCommandBufferBindSeparateSamplers" => {
                let stage = super::count(x[1], 7)?;
                let (slot, limit) = descriptor_slots(name);
                let first = super::count(x[2], limit)?;
                let count = super::count(x[3], limit - first)?;
                if count != 0 {
                    for (index, row) in call.read(x[4], count * 8)?.chunks_exact(8).enumerate() {
                        self.set(
                            stage,
                            slot(first + index),
                            Value::Handle(u64::from_le_bytes(row.try_into().unwrap())),
                        );
                    }
                }
            }
            "nvnCommandBufferPushComputeConstants" | "nvnCommandBufferPushGraphicsConstants" => {
                let offset = super::count(x[2], 256)?;
                let count = super::count(x[3], 256 - offset)?;
                if offset % 4 != 0 || count % 4 != 0 {
                    return Err(fault("unaligned NVN constant push"));
                }
                let compute = name.contains("Compute");
                let bank = (x[1] & 7) as usize;
                let stages_mask = if compute { 32 } else { 255 ^ 32 };
                if count != 0 {
                    for (index, bytes) in call.read(x[4], count)?.chunks_exact(4).enumerate() {
                        for stage in stages(stages_mask) {
                            self.set(
                                stage,
                                Slot::Constant(bank, offset / 4 + index),
                                Value::Word(u32::from_le_bytes(bytes.try_into().unwrap())),
                            );
                        }
                    }
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

fn descriptor_slots(name: &str) -> (fn(usize) -> Slot, usize) {
    if name.contains("Image") {
        (Slot::Image, 32)
    } else if name.contains("Sampler") {
        (Slot::Sampler, 128)
    } else {
        (Slot::Texture, 128)
    }
}

fn stages(mask: u64) -> impl Iterator<Item = usize> {
    (0..8).filter(move |stage| mask & (1 << stage) != 0)
}

pub(super) fn owns(name: &str) -> bool {
    let op = name.strip_prefix("nvnCommandBuffer").unwrap_or_default();
    if let Some(field) = op.strip_prefix("Bind") {
        field == "Program"
            || [
                "UniformBuffer",
                "StorageBuffer",
                "Texture",
                "Sampler",
                "Image",
                "SeparateTexture",
                "SeparateSampler",
            ]
            .iter()
            .any(|prefix| field.starts_with(prefix))
    } else {
        matches!(op, "SetTexturePool" | "SetSamplerPool")
            || op.starts_with("PushComputeConstants")
            || op.starts_with("PushGraphicsConstants")
    }
}

fn effective_buffer(address: u64, size: u64, uniform: bool) -> Result<Range, BootFault> {
    super::arguments::buffer(address, size, uniform).map_err(super::arguments::Invalid::fault)
}
