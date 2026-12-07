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
                        out.set_program(stage, source);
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
            if !want.is_subset_of(have) {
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

    #[inline]
    fn set_buffer(&mut self, stage: usize, slot: Slot, value: Range) {
        let cur = &self.stages[stage];
        let same = match slot {
            Slot::Uniform(index) => cur.bindings.ubo[index] == value,
            Slot::Storage(index) => cur.bindings.ssbo[index] == value,
            _ => unreachable!("typed buffer binding setter"),
        };
        if !same {
            let current = Arc::make_mut(&mut self.stages[stage]);
            match slot {
                Slot::Uniform(index) => current.bindings.ubo[index] = value,
                Slot::Storage(index) => current.bindings.ssbo[index] = value,
                _ => unreachable!(),
            }
        }
        self.patch.mark_slot(stage, slot);
    }

    #[inline]
    fn set_handle(&mut self, stage: usize, slot: Slot, value: u64) {
        let cur = &self.stages[stage];
        let deferred = cur.deferred_tables & Stage::table_bit(slot) != 0
            && cur.deferred.as_ref().is_some_and(|s| s.contains_key(&slot));
        let same = !deferred
            && match slot {
                Slot::Texture(index) => cur.bindings.textures[index] == value,
                Slot::Sampler(index) => cur.bindings.samplers[index] == value,
                Slot::Image(index) => cur.bindings.images[index] == value,
                _ => unreachable!("typed handle binding setter"),
            };
        if !same {
            let current = Arc::make_mut(&mut self.stages[stage]);
            if deferred {
                Self::clear_deferred_slot(current, slot);
            }
            match slot {
                Slot::Texture(index) => current.bindings.textures.set(index, value),
                Slot::Sampler(index) => current.bindings.samplers.set(index, value),
                Slot::Image(index) => {
                    if current.bindings.images[index] != value {
                        current.bindings.images[index] = value;
                    }
                }
                _ => unreachable!(),
            }
        }
        self.patch.mark_slot(stage, slot);
    }

    #[inline]
    fn set_program(&mut self, stage: usize, source: Option<Arc<Source>>) {
        let same = match (&self.stages[stage].source, &source) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            Arc::make_mut(&mut self.stages[stage]).source = source;
        }
        self.patch.mark_slot(stage, Slot::Program);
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
                    let handle = *values
                        .get(address)
                        .ok_or_else(|| fault("missing submit-time NVN handle"))?;
                    out.set_handle(stage, slot, handle);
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
            if have.is_subset_of(written) {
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
                if !unresolved.is_empty() {
                    Self::merge_stage_words(
                        &mut self.stages[stage],
                        &other.stages[stage],
                        unresolved.words(),
                    );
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

    /// Batch-merge `unresolved` word bits from `src` into `dst_arc`, taking
    /// `Arc::make_mut` on `Stage` and each modified table at most once.
    fn merge_stage_words(dst_arc: &mut Arc<Stage>, src: &Stage, words: &[u64; 14]) {
        let dst = Arc::make_mut(dst_arc);
        let w0 = words[0];
        if w0 != 0 {
            if w0 & 1 != 0 {
                dst.source.clone_from(&src.source);
            }
            let ubo_bits = (w0 >> 1) & ((1 << 18) - 1);
            if ubo_bits != 0 {
                let src_ubo = &*src.bindings.ubo;
                let cur_ubo = &*dst.bindings.ubo;
                let mut rem = ubo_bits;
                let mut diff = None;
                while rem != 0 {
                    let i = rem.trailing_zeros() as usize;
                    rem &= rem - 1;
                    if cur_ubo[i] != src_ubo[i] {
                        diff = Some((i, rem));
                        break;
                    }
                }
                if let Some((first, mut rem)) = diff {
                    let dst_ubo = &mut *dst.bindings.ubo;
                    dst_ubo[first] = src_ubo[first];
                    while rem != 0 {
                        let i = rem.trailing_zeros() as usize;
                        rem &= rem - 1;
                        dst_ubo[i] = src_ubo[i];
                    }
                }
            }
            let ssbo_bits = (w0 >> 19) & ((1 << 16) - 1);
            if ssbo_bits != 0 {
                let src_ssbo = &*src.bindings.ssbo;
                let cur_ssbo = &*dst.bindings.ssbo;
                let mut rem = ssbo_bits;
                let mut diff = None;
                while rem != 0 {
                    let i = rem.trailing_zeros() as usize;
                    rem &= rem - 1;
                    if cur_ssbo[i] != src_ssbo[i] {
                        diff = Some((i, rem));
                        break;
                    }
                }
                if let Some((first, mut rem)) = diff {
                    let dst_ssbo = &mut *dst.bindings.ssbo;
                    dst_ssbo[first] = src_ssbo[first];
                    while rem != 0 {
                        let i = rem.trailing_zeros() as usize;
                        rem &= rem - 1;
                        dst_ssbo[i] = src_ssbo[i];
                    }
                }
            }
        }
        let any_deferred = dst.deferred_tables | src.deferred_tables;
        let w1 = words[1] & 0xffff_ffff;
        if w1 != 0 {
            if any_deferred & DEFERRED_IMAGE != 0 {
                Self::merge_deferred_group(dst, src, w1, Slot::Image, |d, s, i| {
                    if d.bindings.images[i] != s.bindings.images[i] {
                        d.bindings.images[i] = s.bindings.images[i];
                    }
                });
            } else {
                let src_img = &*src.bindings.images;
                let cur_img = &*dst.bindings.images;
                let mut rem = w1;
                let mut diff = None;
                while rem != 0 {
                    let i = rem.trailing_zeros() as usize;
                    rem &= rem - 1;
                    if cur_img[i] != src_img[i] {
                        diff = Some((i, rem));
                        break;
                    }
                }
                if let Some((first, mut rem)) = diff {
                    let dst_img = &mut *dst.bindings.images;
                    dst_img[first] = src_img[first];
                    while rem != 0 {
                        let i = rem.trailing_zeros() as usize;
                        rem &= rem - 1;
                        dst_img[i] = src_img[i];
                    }
                }
            }
        }
        if (words[2] | words[3]) != 0 {
            if any_deferred & DEFERRED_TEXTURE != 0 {
                for half in 0..2 {
                    let w = words[2 + half];
                    if w != 0 {
                        Self::merge_deferred_group(
                            dst,
                            src,
                            w,
                            |i| Slot::Texture(half * 64 + i),
                            |d, s, i| {
                                let idx = half * 64 + i;
                                d.bindings.textures.set(idx, s.bindings.textures[idx]);
                            },
                        );
                    }
                }
            } else {
                let mut changed = false;
                for chunk in 0..4 {
                    let bits =
                        ((words[2 + (chunk >> 1)] >> ((chunk & 1) * 32)) & 0xffff_ffff) as u32;
                    changed |=
                        dst.bindings
                            .textures
                            .merge_chunk_bits(chunk, bits, &src.bindings.textures);
                }
                if changed {
                    dst.bindings.textures.bump_version();
                }
            }
        }
        if (words[4] | words[5]) != 0 {
            if any_deferred & DEFERRED_SAMPLER != 0 {
                for half in 0..2 {
                    let w = words[4 + half];
                    if w != 0 {
                        Self::merge_deferred_group(
                            dst,
                            src,
                            w,
                            |i| Slot::Sampler(half * 64 + i),
                            |d, s, i| {
                                let idx = half * 64 + i;
                                d.bindings.samplers.set(idx, s.bindings.samplers[idx]);
                            },
                        );
                    }
                }
            } else {
                let mut changed = false;
                for chunk in 0..4 {
                    let bits =
                        ((words[4 + (chunk >> 1)] >> ((chunk & 1) * 32)) & 0xffff_ffff) as u32;
                    changed |=
                        dst.bindings
                            .samplers
                            .merge_chunk_bits(chunk, bits, &src.bindings.samplers);
                }
                if changed {
                    dst.bindings.samplers.bump_version();
                }
            }
        }
        for (bank, &bits) in words[6..].iter().enumerate() {
            if bits == 0 {
                continue;
            }
            if bits == u64::MAX {
                if !dst.bindings.roots[bank].same_ptr(&src.bindings.roots[bank])
                    && dst.bindings.roots[bank] != src.bindings.roots[bank]
                {
                    dst.bindings.roots[bank] = src.bindings.roots[bank].clone();
                }
                continue;
            }
            let src_bank = &*src.bindings.roots[bank];
            let cur_bank = &*dst.bindings.roots[bank];
            let mut rem = bits;
            let mut diff = None;
            while rem != 0 {
                let i = rem.trailing_zeros() as usize;
                rem &= rem - 1;
                if cur_bank[i] != src_bank[i] {
                    diff = Some((i, rem));
                    break;
                }
            }
            if let Some((first, mut rem)) = diff {
                let dst_bank = &mut *dst.bindings.roots[bank];
                dst_bank[first] = src_bank[first];
                while rem != 0 {
                    let i = rem.trailing_zeros() as usize;
                    rem &= rem - 1;
                    dst_bank[i] = src_bank[i];
                }
            }
        }
    }

    fn merge_deferred_group(
        dst: &mut Stage,
        src: &Stage,
        mut bits: u64,
        slot_fn: impl Fn(usize) -> Slot,
        mut copy_concrete: impl FnMut(&mut Stage, &Stage, usize),
    ) {
        while bits != 0 {
            let i = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            let slot = slot_fn(i);
            if let Some(&addr) = src.deferred.as_ref().and_then(|m| m.get(&slot)) {
                Arc::make_mut(dst.deferred.get_or_insert_with(Default::default)).insert(slot, addr);
                dst.deferred_tables |= Stage::table_bit(slot);
            } else {
                Self::clear_deferred_slot(dst, slot);
                copy_concrete(dst, src, i);
            }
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
