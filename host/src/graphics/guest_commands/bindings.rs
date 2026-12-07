//! Convert SDK setters to versioned stage state. The outgoing patch keeps only
//! the final write to each binding, so CallCommands never replays the setters.
use super::{BootFault, Call, fault};
use crate::graphics::guest_memory::{DescriptorPool, Resources};
use crate::graphics::guest_shaders::{self, Bindings, Range};
use shader::native::Source;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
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
    written_stages: u8,
    pub texture_pool: Option<DescriptorPool>,
    pub sampler_pool: Option<DescriptorPool>,
}

impl Patch {
    #[inline]
    pub(super) fn stage_writes_mask(&self) -> u8 {
        self.written_stages
    }

    #[inline]
    fn contains(&self, stage: usize, slot: Slot) -> bool {
        self.writes[stage]
            .as_ref()
            .is_some_and(|mask| mask.contains(slot))
    }

    #[inline]
    fn contains_range(&self, stage: usize, first_bit: usize, count: usize) -> bool {
        self.writes[stage]
            .as_ref()
            .is_some_and(|mask| mask.contains_range(first_bit, count))
    }

    #[inline]
    fn mark_slot(&mut self, stage: usize, slot: Slot) {
        if let Some(mask) = &mut self.writes[stage] {
            if !mask.contains(slot) {
                Arc::make_mut(mask).insert(slot);
            }
        } else {
            let mut mask = Mask::EMPTY;
            mask.insert(slot);
            self.writes[stage] = Some(Arc::new(mask));
            self.written_stages |= 1u8 << stage;
        }
    }

    #[inline]
    fn mark_range(&mut self, stage: usize, first_bit: usize, count: usize) {
        if let Some(mask) = &mut self.writes[stage] {
            if !mask.contains_range(first_bit, count) {
                Arc::make_mut(mask).insert_range(first_bit, count);
            }
        } else if count != 0 {
            let mut mask = Mask::EMPTY;
            mask.insert_range(first_bit, count);
            self.writes[stage] = Some(Arc::new(mask));
            self.written_stages |= 1u8 << stage;
        }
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
    pub bindings: Bindings,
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
            Slot::Texture(_) => (
                DEFERRED_TEXTURE,
                Slot::Texture(0)..=Slot::Texture(usize::MAX),
            ),
            Slot::Sampler(_) => (
                DEFERRED_SAMPLER,
                Slot::Sampler(0)..=Slot::Sampler(usize::MAX),
            ),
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

fn empty_stage() -> Arc<Stage> {
    static EMPTY: OnceLock<Arc<Stage>> = OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::new(Stage::default())))
}

#[derive(Clone)]
pub(super) struct Registers {
    pub stages: [Arc<Stage>; 8],
    pub patch: Patch,
}

impl Default for Registers {
    #[inline]
    fn default() -> Self {
        Self {
            stages: std::array::from_fn(|_| empty_stage()),
            patch: Patch::default(),
        }
    }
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

    pub(super) fn apply_cow(self, registers: &mut Arc<Registers>) {
        match self {
            Self::TexturePool(pool) => {
                if registers
                    .patch
                    .texture_pool
                    .as_ref()
                    .is_some_and(|have| have.identity() == pool.identity())
                {
                    return;
                }
                Arc::make_mut(registers).patch.texture_pool = Some(pool);
            }
            Self::SamplerPool(pool) => {
                if registers
                    .patch
                    .sampler_pool
                    .as_ref()
                    .is_some_and(|have| have.identity() == pool.identity())
                {
                    return;
                }
                Arc::make_mut(registers).patch.sampler_pool = Some(pool);
            }
            Self::Program { mask, program } => {
                let mut owner = Some(registers);
                let mut regs: Option<&mut Registers> = None;
                for stage in stages(mask) {
                    let source = program.as_ref().and_then(|p| p.source(stage));
                    if let Some(source) = &source {
                        source.queue_analysis();
                    }
                    let view: &Registers =
                        regs.as_deref().unwrap_or_else(|| owner.as_deref().unwrap());
                    let same = view.patch.contains(stage, Slot::Program)
                        && match (&view.stages[stage].source, &source) {
                            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                            (None, None) => true,
                            _ => false,
                        };
                    if !same {
                        let out = regs.get_or_insert_with(|| Arc::make_mut(owner.take().unwrap()));
                        out.set(stage, Slot::Program, Value::Program(source));
                    }
                }
            }
        }
    }
}

impl Registers {
    pub fn covers(&self, other: &Self) -> bool {
        if std::ptr::eq(self, other) {
            return true;
        }
        let patch = &other.patch;
        if patch.written_stages & !self.patch.written_stages != 0 {
            return false;
        }
        let pool = |want: &Option<DescriptorPool>, have: &Option<DescriptorPool>| {
            want.as_ref().is_none_or(|want| {
                have.as_ref()
                    .is_some_and(|have| want.identity() == have.identity())
            })
        };
        if !pool(&patch.texture_pool, &self.patch.texture_pool)
            || !pool(&patch.sampler_pool, &self.patch.sampler_pool)
        {
            return false;
        }
        let mut remaining = patch.written_stages;
        while remaining != 0 {
            let i = remaining.trailing_zeros() as usize;
            remaining &= remaining - 1;
            let want = patch.writes[i].as_deref().unwrap();
            let have = self.patch.writes[i].as_deref().unwrap();
            if want.without(have) != Mask::EMPTY {
                return false;
            }
            if !Arc::ptr_eq(&self.stages[i], &other.stages[i])
                && !want.equal_values(&self.stages[i], &other.stages[i])
            {
                return false;
            }
        }
        true
    }

    fn clear_deferred_slot(current: &mut Stage, slot: Slot) {
        if current.deferred_tables & Stage::table_bit(slot) != 0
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
    }

    fn set(&mut self, stage: usize, slot: Slot, value: Value) {
        let current = Arc::make_mut(&mut self.stages[stage]);
        if !matches!(value, Value::Deferred(_)) {
            Self::clear_deferred_slot(current, slot);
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
                    current.bindings.ubo[index] = *value;
                }
            }
            (Value::Buffer(value), Slot::Storage(index)) => {
                if current.bindings.ssbo[index] != *value {
                    current.bindings.ssbo[index] = *value;
                }
            }
            (Value::Handle(value), Slot::Texture(index)) => {
                current.bindings.textures.set(index, *value);
            }
            (Value::Handle(value), Slot::Sampler(index)) => {
                current.bindings.samplers.set(index, *value);
            }
            (Value::Handle(value), Slot::Image(index)) => {
                if current.bindings.images[index] != *value {
                    current.bindings.images[index] = *value;
                }
            }
            (Value::Word(value), Slot::Constant(bank, index)) => {
                if current.bindings.roots[bank][index] != *value {
                    current.bindings.roots[bank][index] = *value;
                }
            }
            _ => unreachable!("typed shader binding setter"),
        }
        self.patch.mark_slot(stage, slot);
    }

    pub fn resolve(
        registers: &mut Arc<Self>,
        values: &BTreeMap<u64, u64>,
    ) -> Result<(), BootFault> {
        for stage in 0..8 {
            if registers.stages[stage].deferred_tables != 0
                && let Some(symbols) = registers.stages[stage].deferred.clone()
            {
                let out = Arc::make_mut(registers);
                {
                    let current = Arc::make_mut(&mut out.stages[stage]);
                    current.deferred = None;
                    current.deferred_tables = 0;
                }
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
            let current = Arc::make_mut(&mut self.stages[stage]);
            let symbols = Arc::make_mut(current.deferred.get_or_insert_with(Default::default));
            current.deferred_tables |= Stage::table_bit(slot(first));
            for index in 0..count {
                let at = x[4] + (index * 8) as u64;
                symbols.insert(slot(first + index), at);
                sources.insert(at);
            }
            self.patch.mark_range(stage, slot(first).bit(), count);
        }
        Ok(())
    }

    pub fn merge(&mut self, other: &Self) {
        let patch = &other.patch;
        let mut remaining = patch.written_stages;
        while remaining != 0 {
            let stage = remaining.trailing_zeros() as usize;
            remaining &= remaining - 1;
            let mask = patch.writes[stage].as_ref().unwrap();
            let written = mask.as_ref();
            let have = self.patch.writes[stage].as_deref().unwrap_or(&Mask::EMPTY);
            if have.without(written) == Mask::EMPTY {
                self.stages[stage] = Arc::clone(&other.stages[stage]);
                self.patch.writes[stage] = Some(Arc::clone(mask));
                self.patch.written_stages |= 1u8 << stage;
            } else {
                let unresolved = written.unresolved(&self.stages[stage], &other.stages[stage]);
                // Even an equal value can be a new explicit override of
                // inherited state. Preserve write ownership independently.
                let combined = have.union(written);
                if &combined != have {
                    self.patch.writes[stage] = Some(Arc::new(combined));
                    self.patch.written_stages |= 1u8 << stage;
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

    pub fn record_local_cow(
        registers: &mut Arc<Self>,
        call: &Call<'_>,
        op: &str,
    ) -> Result<bool, BootFault> {
        let x = call.cpu.x;
        match op {
            "BindUniformBuffers"
            | "BindStorageBuffers"
            | "BindUniformBuffersDeferred"
            | "BindStorageBuffersDeferred" => {
                let stage = super::count(x[1], 7)?;
                let uniform = op.as_bytes()[4] == b'U';
                let limit = if uniform { 18 } else { 16 };
                let first = super::count(x[2], limit)?;
                let count = super::count(x[3], limit - first)?;
                if count != 0 {
                    let mut raw = [0u8; 18 * 16];
                    call.read_into(x[4], &mut raw[..count * 16])?;
                    let mut ranges = [Range::default(); 18];
                    for (dst, row) in ranges[..count]
                        .iter_mut()
                        .zip(raw[..count * 16].chunks_exact(16))
                    {
                        let address = u64::from_le_bytes(row[..8].try_into().unwrap());
                        let size = u64::from_le_bytes(row[8..].try_into().unwrap());
                        *dst = effective_buffer(address, size, uniform)?;
                    }
                    let first_bit = if uniform { 1 + first } else { 19 + first };
                    let existing = if uniform {
                        &registers.stages[stage].bindings.ubo[first..first + count]
                    } else {
                        &registers.stages[stage].bindings.ssbo[first..first + count]
                    };
                    let values_match = existing == &ranges[..count];
                    if values_match && registers.patch.contains_range(stage, first_bit, count) {
                        return Ok(true);
                    }
                    let regs = Arc::make_mut(registers);
                    if !values_match {
                        let current = Arc::make_mut(&mut regs.stages[stage]);
                        if uniform {
                            current.bindings.ubo[first..first + count]
                                .copy_from_slice(&ranges[..count]);
                        } else {
                            current.bindings.ssbo[first..first + count]
                                .copy_from_slice(&ranges[..count]);
                        }
                    }
                    regs.patch.mark_range(stage, first_bit, count);
                }
            }
            "BindTextures" | "BindImages" | "BindSeparateTextures" | "BindSeparateSamplers" => {
                let stage = super::count(x[1], 7)?;
                let (slot, limit) = descriptor_slots(op);
                let first = super::count(x[2], limit)?;
                let count = super::count(x[3], limit - first)?;
                if count != 0 {
                    let mut stack = [0u64; 32];
                    let heap: Vec<u64>;
                    let handles: &[u64] = if count <= stack.len() {
                        let mut raw = [0u8; 32 * 8];
                        call.read_into(x[4], &mut raw[..count * 8])?;
                        for (dst, chunk) in stack[..count]
                            .iter_mut()
                            .zip(raw[..count * 8].chunks_exact(8))
                        {
                            *dst = u64::from_le_bytes(chunk.try_into().unwrap());
                        }
                        &stack[..count]
                    } else {
                        let raw = call.read(x[4], count * 8)?;
                        heap = raw
                            .chunks_exact(8)
                            .map(|chunk| u64::from_le_bytes(chunk.try_into().unwrap()))
                            .collect();
                        &heap
                    };
                    let first_slot = slot(first);
                    let first_bit = first_slot.bit();
                    let bit = Stage::table_bit(first_slot);
                    let has_deferred = registers.stages[stage].deferred_tables & bit != 0;
                    let values_match = !has_deferred
                        && match first_slot {
                            Slot::Image(_) => {
                                &registers.stages[stage].bindings.images[first..first + count]
                                    == handles
                            }
                            Slot::Texture(_) => handles.iter().enumerate().all(|(i, &h)| {
                                registers.stages[stage].bindings.textures[first + i] == h
                            }),
                            Slot::Sampler(_) => handles.iter().enumerate().all(|(i, &h)| {
                                registers.stages[stage].bindings.samplers[first + i] == h
                            }),
                            _ => unreachable!(),
                        };
                    if values_match && registers.patch.contains_range(stage, first_bit, count) {
                        return Ok(true);
                    }
                    let regs = Arc::make_mut(registers);
                    if !values_match {
                        let current = Arc::make_mut(&mut regs.stages[stage]);
                        if current.deferred_tables & bit != 0 {
                            for index in 0..count {
                                Self::clear_deferred_slot(current, slot(first + index));
                            }
                        }
                        match first_slot {
                            Slot::Image(_) => {
                                let dst = &mut current.bindings.images[first..first + count];
                                if dst != handles {
                                    dst.copy_from_slice(handles);
                                }
                            }
                            Slot::Texture(_) => {
                                current.bindings.textures.set_slice(first, handles);
                            }
                            Slot::Sampler(_) => {
                                current.bindings.samplers.set_slice(first, handles);
                            }
                            _ => unreachable!(),
                        }
                    }
                    regs.patch.mark_range(stage, first_bit, count);
                }
            }
            "PushComputeConstants" | "PushGraphicsConstants" => {
                let offset = super::count(x[2], 256)?;
                let count = super::count(x[3], 256 - offset)?;
                if offset % 4 != 0 || count % 4 != 0 {
                    return Err(fault("unaligned NVN constant push"));
                }
                let compute = op.as_bytes()[4] == b'C';
                let bank = (x[1] & 7) as usize;
                let stages_mask = if compute { 32 } else { 255 ^ 32 };
                if count != 0 {
                    let words_count = count / 4;
                    let first_word = offset / 4;
                    let mut raw = [0u8; 256];
                    call.read_into(x[4], &mut raw[..count])?;
                    let mut words = [0u32; 64];
                    for (dst, chunk) in words[..words_count]
                        .iter_mut()
                        .zip(raw[..count].chunks_exact(4))
                    {
                        *dst = u32::from_le_bytes(chunk.try_into().unwrap());
                    }
                    let first_bit = 384 + 64 * bank + first_word;
                    let mut owner = Some(registers);
                    let mut regs: Option<&mut Registers> = None;
                    for stage in stages(stages_mask) {
                        let view: &Registers =
                            regs.as_deref().unwrap_or_else(|| owner.as_deref().unwrap());
                        let values_match = &view.stages[stage].bindings.roots[bank]
                            [first_word..first_word + words_count]
                            == &words[..words_count];
                        if values_match && view.patch.contains_range(stage, first_bit, words_count)
                        {
                            continue;
                        }
                        let out = regs.get_or_insert_with(|| Arc::make_mut(owner.take().unwrap()));
                        if !values_match {
                            let current = Arc::make_mut(&mut out.stages[stage]);
                            current.bindings.roots[bank][first_word..first_word + words_count]
                                .copy_from_slice(&words[..words_count]);
                        }
                        out.patch.mark_range(stage, first_bit, words_count);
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
    let mut remaining = (mask & 255) as u8;
    std::iter::from_fn(move || {
        if remaining == 0 {
            return None;
        }
        let stage = remaining.trailing_zeros() as usize;
        remaining &= remaining - 1;
        Some(stage)
    })
}

pub(super) fn owns_op(op: &str) -> bool {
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
