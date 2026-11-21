//! Convert SDK setters to versioned stage state. The outgoing patch keeps only
//! the final write to each binding, so CallCommands never replays the setters.
use super::{BootFault, Call, fault};
use crate::graphics::guest_memory::{DescriptorPool, Resources};
use crate::graphics::guest_shaders::{self, Bindings, Range};
use shader::native::Source;
use std::collections::BTreeMap;
use std::sync::Arc;
mod projection;
mod slots;
pub(in crate::graphics) use projection::BindingProjection;
pub(in crate::graphics::guest_commands) use projection::{BindingOwners, OutputBindings};
use slots::Mask;
pub(super) use slots::ShaderNeeds;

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

#[derive(Clone, Default)]
pub(super) struct Stage {
    deferred: Option<Arc<BTreeMap<Slot, u64>>>,
    pub source: Option<Arc<Source>>,
    pub bindings: Arc<Bindings>,
}

#[derive(Clone, Default)]
pub(super) struct Registers {
    pub stages: [Stage; 8],
    pub patch: Patch,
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
            }
        }
        match (&value, slot) {
            (Value::Deferred(address), Slot::Texture(_) | Slot::Sampler(_) | Slot::Image(_)) => {
                Arc::make_mut(current.deferred.get_or_insert_with(Default::default))
                    .insert(slot, *address);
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

    pub fn record_owned(
        &mut self,
        shaders: &guest_shaders::State,
        resources: &Resources,
        call: &Call<'_>,
        name: &str,
    ) -> Result<bool, BootFault> {
        let x = call.cpu.x;
        match name {
            "nvnCommandBufferSetTexturePool" => {
                self.patch.texture_pool = Some(resources.descriptor_pool(x[1], false)?);
            }
            "nvnCommandBufferSetSamplerPool" => {
                self.patch.sampler_pool = Some(resources.descriptor_pool(x[1], true)?);
            }
            "nvnCommandBufferBindProgram" => {
                if x[2] & !255 != 0 {
                    return Err(fault(("invalid NVN program stage mask", x[2])));
                }
                let program = if x[1] == 0 {
                    None
                } else {
                    Some(shaders.program(x[1])?)
                };
                for stage in stages(x[2]) {
                    let source = program.as_ref().and_then(|p| p.source(stage));
                    if let Some(source) = &source {
                        source.queue_analysis();
                    }
                    self.set(stage, Slot::Program, Value::Program(source));
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub fn record_local(&mut self, call: &Call<'_>, name: &str) -> Result<bool, BootFault> {
        let x = call.cpu.x;
        match name {
            "nvnCommandBufferBindUniformBuffer"
            | "nvnCommandBufferBindStorageBuffer"
            | "nvnCommandBufferBindUniformBuffers"
            | "nvnCommandBufferBindStorageBuffers"
            | "nvnCommandBufferBindUniformBuffersDeferred"
            | "nvnCommandBufferBindStorageBuffersDeferred" => {
                let stage = super::count(x[1], 7)?;
                let uniform = name.contains("Uniform");
                let limit = if uniform { 18 } else { 16 };
                let first = super::count(x[2], limit)?;
                let array = !name.ends_with("Buffer");
                let count = if array {
                    super::count(x[3], limit - first)?
                } else {
                    1
                };
                if first + count > limit {
                    return Err(fault("invalid NVN buffer slot"));
                }
                let slot = if uniform {
                    Slot::Uniform
                } else {
                    Slot::Storage
                };
                if array {
                    if count != 0 {
                        for (index, row) in
                            call.read(x[4], count * 16)?.chunks_exact(16).enumerate()
                        {
                            let address = u64::from_le_bytes(row[..8].try_into().unwrap());
                            let size = u64::from_le_bytes(row[8..].try_into().unwrap());
                            self.set(
                                stage,
                                slot(first + index),
                                Value::Buffer(effective_buffer(address, size, uniform)?),
                            );
                        }
                    }
                } else {
                    self.set(
                        stage,
                        slot(first),
                        Value::Buffer(effective_buffer(x[3], x[4], uniform)?),
                    );
                }
            }
            "nvnCommandBufferBindTexture"
            | "nvnCommandBufferBindImage"
            | "nvnCommandBufferBindSeparateTexture"
            | "nvnCommandBufferBindSeparateSampler"
            | "nvnCommandBufferBindTextures"
            | "nvnCommandBufferBindImages"
            | "nvnCommandBufferBindSeparateTextures"
            | "nvnCommandBufferBindSeparateSamplers" => {
                let stage = super::count(x[1], 7)?;
                let (slot, limit) = descriptor_slots(name);
                let first = super::count(x[2], limit)?;
                if name.ends_with('s') {
                    let count = super::count(x[3], limit - first)?;
                    if count != 0 {
                        for (index, row) in call.read(x[4], count * 8)?.chunks_exact(8).enumerate()
                        {
                            self.set(
                                stage,
                                slot(first + index),
                                Value::Handle(u64::from_le_bytes(row.try_into().unwrap())),
                            );
                        }
                    }
                } else {
                    if first == limit {
                        return Err(fault("invalid NVN descriptor slot"));
                    }
                    self.set(stage, slot(first), Value::Handle(x[3]));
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
    let size = if uniform {
        let size = super::add(size, 255)? & !255;
        if size > 65536 {
            return Err(fault("NVN uniform buffer exceeds the 64 KiB limit"));
        }
        size
    } else {
        size
    };
    // Stage preparation needs the effective hardware extent, not the
    // application's unrounded uniform size. Device mapping is a later proof.
    super::add(address, size)?;
    Ok(Range { address, size })
}
