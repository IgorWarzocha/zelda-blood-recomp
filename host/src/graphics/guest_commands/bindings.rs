//! Convert SDK setters to versioned stage state. The outgoing patch keeps only
//! the final write to each binding, so CallCommands never replays the setters.
use super::{BootFault, Call, fault};
use crate::graphics::guest_memory::{DescriptorPool, Resources};
use crate::graphics::guest_shaders::{self, Bindings, Range};
use shader::native::Source;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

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
    Word(u32),
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Program(Some(a)), Self::Program(Some(b))) => Arc::ptr_eq(a, b),
            (Self::Program(None), Self::Program(None)) => true,
            (Self::Buffer(a), Self::Buffer(b)) => a == b,
            (Self::Handle(a), Self::Handle(b)) => a == b,
            (Self::Word(a), Self::Word(b)) => a == b,
            _ => false,
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Patch {
    writes: BTreeMap<(usize, Slot), Value>,
    pub texture_pool: Option<DescriptorPool>,
    pub sampler_pool: Option<DescriptorPool>,
}

#[derive(Clone, Default)]
pub(super) struct Stage {
    pub source: Option<Arc<Source>>,
    pub bindings: Arc<Bindings>,
}

#[derive(Clone, Default)]
pub(super) struct Registers {
    pub stages: [Stage; 8],
    pub patch: Patch,
}

impl Registers {
    pub fn covers(&self, patch: &Patch) -> bool {
        let pool = |want: &Option<DescriptorPool>, have: &Option<DescriptorPool>| {
            want.as_ref().is_none_or(|want| {
                have.as_ref()
                    .is_some_and(|have| want.identity() == have.identity())
            })
        };
        pool(&patch.texture_pool, &self.patch.texture_pool)
            && pool(&patch.sampler_pool, &self.patch.sampler_pool)
            && patch
                .writes
                .iter()
                .all(|(slot, value)| self.patch.writes.get(slot) == Some(value))
    }

    fn set(&mut self, stage: usize, slot: Slot, value: Value) {
        let current = &mut self.stages[stage];
        match (&value, slot) {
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
        self.patch.writes.insert((stage, slot), value);
    }

    pub fn merge(&mut self, patch: &Patch) {
        for (&(stage, slot), value) in &patch.writes {
            self.set(stage, slot, value.clone());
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
                let (slot, limit): (fn(usize) -> Slot, _) = if name.contains("Image") {
                    (Slot::Image, 32)
                } else if name.contains("Sampler") {
                    (Slot::Sampler, 128)
                } else {
                    (Slot::Texture, 128)
                };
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

/// Each selected stage inherits all applicable slots except those that every
/// consumer of that stage overrides locally. The inherited complement can
/// include a runtime-indexed shader operand, so it remains conservative.
#[derive(Default)]
pub(super) struct ShaderNeeds {
    overwritten: [Option<BTreeSet<Slot>>; 8],
    textures: bool,
    samplers: bool,
}

impl ShaderNeeds {
    fn add(&mut self, stage: usize, written: impl Iterator<Item = Slot>) {
        let written: BTreeSet<_> = written.collect();
        if let Some(previous) = &mut self.overwritten[stage] {
            previous.retain(|slot| written.contains(slot));
        } else {
            self.overwritten[stage] = Some(written);
        }
    }

    pub fn note(&mut self, mask: u8, local: &Patch) {
        self.textures |= local.texture_pool.is_none();
        self.samplers |= local.sampler_pool.is_none();
        for stage in stages(u64::from(mask)) {
            if let Some(previous) = &mut self.overwritten[stage] {
                previous.retain(|slot| local.writes.contains_key(&(stage, *slot)));
            } else {
                self.add(
                    stage,
                    local
                        .writes
                        .range((stage, Slot::Program)..)
                        .take_while(|((s, _), _)| *s == stage)
                        .map(|((_, slot), _)| *slot),
                );
            }
        }
    }

    pub fn include(&mut self, child: &Self, local: &Patch) {
        self.textures |= child.textures && local.texture_pool.is_none();
        self.samplers |= child.samplers && local.sampler_pool.is_none();
        for (stage, writes) in child.overwritten.iter().enumerate() {
            if let Some(writes) = writes {
                self.add(
                    stage,
                    writes.iter().copied().chain(
                        local
                            .writes
                            .range((stage, Slot::Program)..)
                            .take_while(|((s, _), _)| *s == stage)
                            .map(|((_, slot), _)| *slot),
                    ),
                );
            }
        }
    }

    pub fn equal(&self, a: &Registers, b: &Registers) -> bool {
        let same_pool = |a: &Option<DescriptorPool>, b: &Option<DescriptorPool>| {
            a.as_ref().map(DescriptorPool::identity) == b.as_ref().map(DescriptorPool::identity)
        };
        if self.textures && !same_pool(&a.patch.texture_pool, &b.patch.texture_pool)
            || self.samplers && !same_pool(&a.patch.sampler_pool, &b.patch.sampler_pool)
        {
            return false;
        }
        if self.overwritten.iter().all(Option::is_none) {
            return true;
        }
        let borrowed = |(stage, slot): &(usize, Slot)| {
            self.overwritten[*stage]
                .as_ref()
                .is_some_and(|written| !written.contains(slot))
        };
        a.patch.writes.iter().filter(|(at, _)| borrowed(at)).eq(b
            .patch
            .writes
            .iter()
            .filter(|(at, _)| borrowed(at)))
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
