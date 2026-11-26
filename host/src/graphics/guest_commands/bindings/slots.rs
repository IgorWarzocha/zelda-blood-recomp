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
    pub(super) fn value(&self, slot: Slot) -> Value {
        if let Some(at) = self.deferred.as_ref().and_then(|s| s.get(&slot)) {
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
    pub(super) fn contains(&self, slot: Slot) -> bool {
        let bit = slot.bit();
        self.0[bit / 64] & (1 << (bit % 64)) != 0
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
        let mut out = *self;
        let (x, y) = (&a.bindings, &b.bindings);
        if a.source.as_ref().map(Arc::as_ptr) == b.source.as_ref().map(Arc::as_ptr) {
            out.0[0] &= !1;
        }
        if std::ptr::eq(&*x.ubo, &*y.ubo) {
            out.0[0] &= !(((1 << 18) - 1) << 1);
        }
        if std::ptr::eq(&*x.ssbo, &*y.ssbo) {
            out.0[0] &= !(((1 << 16) - 1) << 19);
        }
        if a.deferred.as_ref().map(Arc::as_ptr) == b.deferred.as_ref().map(Arc::as_ptr) {
            if std::ptr::eq(&*x.images, &*y.images) {
                out.0[1] = 0;
            }
            if std::ptr::eq(&*x.textures, &*y.textures) {
                out.0[2..4].fill(0);
            }
            if std::ptr::eq(&*x.samplers, &*y.samplers) {
                out.0[4..6].fill(0);
            }
        }
        if std::ptr::eq(&*x.roots, &*y.roots) {
            out.0[6..].fill(0);
        } else {
            for (bank, bits) in out.0[6..].iter_mut().enumerate() {
                if *bits != 0 && std::ptr::eq(&*x.roots[bank], &*y.roots[bank]) {
                    *bits = 0;
                }
            }
        }
        out
    }
    pub(super) fn equal_values(&self, a: &Stage, b: &Stage) -> bool {
        self.unresolved(a, b)
            .slots()
            .all(|slot| a.value(slot) == b.value(slot))
    }
}

/// Only a dispatch can consult inherited shader bindings on a reusable list.
/// The mask contains slots overwritten by every compute consumer.
#[derive(Default)]
pub(in crate::graphics::guest_commands) struct ComputeNeeds {
    overwritten: Option<Arc<Mask>>,
    textures: bool,
    samplers: bool,
}

impl ComputeNeeds {
    fn add(&mut self, recorded: &Arc<Mask>, local: Option<&Mask>) {
        let composed;
        let written = if let Some(local) = local {
            composed = recorded.union(local);
            &composed
        } else {
            recorded.as_ref()
        };
        if let Some(prior) = &mut self.overwritten {
            if !std::ptr::eq(prior.as_ref(), written)
                && prior.0.iter().zip(&written.0).any(|(&p, &w)| p & !w != 0)
            {
                for (p, w) in Arc::make_mut(prior).0.iter_mut().zip(&written.0) {
                    *p &= *w;
                }
            }
        } else {
            self.overwritten = Some(if local.is_some() {
                Arc::new(*written)
            } else {
                recorded.clone()
            });
        }
    }

    pub fn note(&mut self, local: &Patch) {
        static EMPTY: std::sync::LazyLock<Arc<Mask>> = std::sync::LazyLock::new(Default::default);
        self.textures |= local.texture_pool.is_none();
        self.samplers |= local.sampler_pool.is_none();
        self.add(local.writes[5].as_ref().unwrap_or(&EMPTY), None);
    }

    pub fn include(&mut self, child: &Self, local: &Patch) {
        let Some(child_mask) = &child.overwritten else {
            return;
        };
        self.textures |= child.textures && local.texture_pool.is_none();
        self.samplers |= child.samplers && local.sampler_pool.is_none();
        self.add(child_mask, local.writes[5].as_deref());
    }

    pub fn equal(&self, a: &Registers, b: &Registers) -> bool {
        let Some(mask) = &self.overwritten else {
            return true;
        };
        let same_pool = |a: &Option<DescriptorPool>, b: &Option<DescriptorPool>| {
            a.as_ref().map(DescriptorPool::identity) == b.as_ref().map(DescriptorPool::identity)
        };
        let inherited = |patch: &Patch| {
            patch.writes[5]
                .as_deref()
                .unwrap_or(&Mask::EMPTY)
                .without(mask)
        };
        let a_bits = inherited(&a.patch);
        (!self.textures || same_pool(&a.patch.texture_pool, &b.patch.texture_pool))
            && (!self.samplers || same_pool(&a.patch.sampler_pool, &b.patch.sampler_pool))
            && a_bits == inherited(&b.patch)
            && a_bits.equal_values(&a.stages[5], &b.stages[5])
    }
}
