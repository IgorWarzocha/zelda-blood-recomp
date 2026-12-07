//! Stage values live in Bindings. The mask distinguishes inheritance from
//! an explicit write of the default value, without storing that value twice.
use super::{Patch, Registers, Slot, Stage, Value};
use crate::graphics::guest_memory::DescriptorPool;
use std::sync::Arc;

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) struct Mask([u64; 14]);

impl Slot {
    pub(super) fn bit(self) -> usize {
        match self {
            Self::Program => 0,
            Self::Uniform(i) => 1 + i,
            Self::Storage(i) => 19 + i,
            Self::Image(i) => 64 + i,
            Self::Texture(i) => 128 + i,
            Self::Sampler(i) => 256 + i,
            Self::Constant(bank, i) => 384 + 64 * bank + i,
        }
    }

    fn from_bit(bit: usize) -> Self {
        match bit {
            0 => Self::Program,
            1..19 => Self::Uniform(bit - 1),
            19..35 => Self::Storage(bit - 19),
            64..96 => Self::Image(bit - 64),
            128..256 => Self::Texture(bit - 128),
            256..384 => Self::Sampler(bit - 256),
            384..896 => Self::Constant((bit - 384) / 64, bit % 64),
            _ => unreachable!("only qualified SDK slots can be marked"),
        }
    }
}

impl Stage {
    #[inline]
    pub(super) fn slot_eq(&self, other: &Self, slot: Slot) -> bool {
        let bit = Stage::table_bit(slot);
        if (self.deferred_tables | other.deferred_tables) & bit != 0 {
            let a = self.deferred.as_ref().and_then(|s| s.get(&slot));
            let b = other.deferred.as_ref().and_then(|s| s.get(&slot));
            if a.is_some() || b.is_some() {
                return a == b;
            }
        }
        match slot {
            Slot::Program => match (&self.source, &other.source) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            },
            Slot::Uniform(i) => self.bindings.ubo[i] == other.bindings.ubo[i],
            Slot::Storage(i) => self.bindings.ssbo[i] == other.bindings.ssbo[i],
            Slot::Image(i) => self.bindings.images[i] == other.bindings.images[i],
            Slot::Texture(i) => self.bindings.textures[i] == other.bindings.textures[i],
            Slot::Sampler(i) => self.bindings.samplers[i] == other.bindings.samplers[i],
            Slot::Constant(bank, i) => {
                self.bindings.roots[bank][i] == other.bindings.roots[bank][i]
            }
        }
    }

    pub(super) fn value(&self, slot: Slot) -> Value {
        if self.deferred_tables & Stage::table_bit(slot) != 0
            && let Some(at) = self.deferred.as_ref().and_then(|s| s.get(&slot))
        {
            return Value::Deferred(*at);
        }
        match slot {
            Slot::Program => Value::Program(self.source.clone()),
            Slot::Uniform(i) => Value::Buffer(self.bindings.ubo[i]),
            Slot::Storage(i) => Value::Buffer(self.bindings.ssbo[i]),
            Slot::Image(i) => Value::Handle(self.bindings.images[i]),
            Slot::Texture(i) => Value::Handle(self.bindings.textures[i]),
            Slot::Sampler(i) => Value::Handle(self.bindings.samplers[i]),
            Slot::Constant(bank, i) => Value::Word(self.bindings.roots[bank][i]),
        }
    }
}

impl Mask {
    pub(super) const EMPTY: Self = Self([0; 14]);
    pub(super) fn words(&self) -> &[u64; 14] {
        &self.0
    }
    pub(super) fn insert(&mut self, slot: Slot) {
        let bit = slot.bit();
        self.0[bit / 64] |= 1 << (bit % 64);
    }
    #[inline]
    pub(super) fn contains(&self, slot: Slot) -> bool {
        let bit = slot.bit();
        self.0[bit / 64] & (1 << (bit % 64)) != 0
    }
    #[inline]
    pub(super) fn contains_range(&self, first_bit: usize, count: usize) -> bool {
        let mut at = first_bit;
        let mut left = count;
        while left != 0 {
            let word = at / 64;
            let shift = at % 64;
            let take = (64 - shift).min(left);
            let bits = if take == 64 {
                u64::MAX
            } else {
                ((1u64 << take) - 1) << shift
            };
            if self.0[word] & bits != bits {
                return false;
            }
            at += take;
            left -= take;
        }
        true
    }
    #[inline]
    pub(super) fn insert_range(&mut self, first_bit: usize, count: usize) {
        let mut at = first_bit;
        let mut left = count;
        while left != 0 {
            let word = at / 64;
            let shift = at % 64;
            let take = (64 - shift).min(left);
            let bits = if take == 64 {
                u64::MAX
            } else {
                ((1u64 << take) - 1) << shift
            };
            self.0[word] |= bits;
            at += take;
            left -= take;
        }
    }
    pub(super) fn without(&self, other: &Self) -> Self {
        Self(std::array::from_fn(|i| self.0[i] & !other.0[i]))
    }
    pub(super) fn union(&self, other: &Self) -> Self {
        Self(std::array::from_fn(|i| self.0[i] | other.0[i]))
    }
    pub(super) fn slots(&self) -> impl Iterator<Item = Slot> + '_ {
        self.0.iter().enumerate().flat_map(|(word, &bits)| {
            let mut remaining = bits;
            std::iter::from_fn(move || {
                if remaining == 0 {
                    return None;
                }
                let bit = remaining.trailing_zeros() as usize;
                remaining &= remaining - 1;
                Some(Slot::from_bit(word * 64 + bit))
            })
        })
    }
    // Identical owners prove equality for a whole group. Different owners
    // prove nothing: consumers still compare or apply their actual values.
    pub(super) fn unresolved(&self, a: &Stage, b: &Stage) -> Self {
        if std::ptr::eq(a, b) {
            return Self::EMPTY;
        }
        let mut out = *self;
        let (x, y) = (&a.bindings, &b.bindings);
        if a.source.as_ref().map(Arc::as_ptr) == b.source.as_ref().map(Arc::as_ptr) {
            out.0[0] &= !1;
        }
        if x.ubo.same_ptr(&y.ubo) {
            out.0[0] &= !(((1 << 18) - 1) << 1);
        }
        if x.ssbo.same_ptr(&y.ssbo) {
            out.0[0] &= !(((1 << 16) - 1) << 19);
        }
        if a.deferred.as_ref().map(Arc::as_ptr) == b.deferred.as_ref().map(Arc::as_ptr) {
            if out.0[1] != 0 && x.images.same_ptr(&y.images) {
                out.0[1] = 0;
            }
            if out.0[2] != 0 {
                if x.textures.same_chunk(&y.textures, 0) {
                    out.0[2] &= !0xffff_ffff;
                }
                if x.textures.same_chunk(&y.textures, 1) {
                    out.0[2] &= 0xffff_ffff;
                }
            }
            if out.0[3] != 0 {
                if x.textures.same_chunk(&y.textures, 2) {
                    out.0[3] &= !0xffff_ffff;
                }
                if x.textures.same_chunk(&y.textures, 3) {
                    out.0[3] &= 0xffff_ffff;
                }
            }
            if out.0[4] != 0 {
                if x.samplers.same_chunk(&y.samplers, 0) {
                    out.0[4] &= !0xffff_ffff;
                }
                if x.samplers.same_chunk(&y.samplers, 1) {
                    out.0[4] &= 0xffff_ffff;
                }
            }
            if out.0[5] != 0 {
                if x.samplers.same_chunk(&y.samplers, 2) {
                    out.0[5] &= !0xffff_ffff;
                }
                if x.samplers.same_chunk(&y.samplers, 3) {
                    out.0[5] &= 0xffff_ffff;
                }
            }
        }
        if x.roots.same_ptr(&y.roots) {
            out.0[6..].fill(0);
        } else {
            for (bank, bits) in out.0[6..].iter_mut().enumerate() {
                if *bits != 0 && x.roots[bank].same_ptr(&y.roots[bank]) {
                    *bits = 0;
                }
            }
        }
        out
    }
    pub(super) fn equal_values(&self, a: &Stage, b: &Stage) -> bool {
        self.unresolved(a, b).slots().all(|slot| a.slot_eq(b, slot))
    }
}

/// An inherited compute slot matters unless every dispatch overwrites it.
#[derive(Default)]
pub(in crate::graphics::guest_commands) struct ComputeNeeds {
    overwritten: Option<Box<Mask>>,
    textures: bool,
    samplers: bool,
}

impl ComputeNeeds {
    const STAGE: usize = 5;

    fn written(patch: &Patch) -> &Mask {
        patch.writes[Self::STAGE].as_deref().unwrap_or(&Mask::EMPTY)
    }

    fn add(&mut self, written: Mask) {
        if let Some(prior) = &mut self.overwritten {
            for (p, w) in prior.0.iter_mut().zip(written.0) {
                *p &= w;
            }
        } else {
            self.overwritten = Some(Box::new(written));
        }
    }
    pub fn note(&mut self, local: &Patch) {
        self.textures |= local.texture_pool.is_none();
        self.samplers |= local.sampler_pool.is_none();
        self.add(*Self::written(local));
    }
    pub fn include(&mut self, child: &Self, local: &Patch) {
        self.textures |= child.textures && local.texture_pool.is_none();
        self.samplers |= child.samplers && local.sampler_pool.is_none();
        if let Some(child) = &child.overwritten {
            self.add(child.union(Self::written(local)));
        }
    }
    pub fn equal(&self, a: &Registers, b: &Registers) -> bool {
        let same_pool = |a: &Option<DescriptorPool>, b: &Option<DescriptorPool>| {
            a.as_ref().map(DescriptorPool::identity) == b.as_ref().map(DescriptorPool::identity)
        };
        (!self.textures || same_pool(&a.patch.texture_pool, &b.patch.texture_pool))
            && (!self.samplers || same_pool(&a.patch.sampler_pool, &b.patch.sampler_pool))
            && self.overwritten.as_ref().is_none_or(|mask| {
                let a_bits = Self::written(&a.patch).without(mask);
                let b_bits = Self::written(&b.patch).without(mask);
                a_bits == b_bits
                    && a_bits.equal_values(&a.stages[Self::STAGE], &b.stages[Self::STAGE])
            })
    }
}
