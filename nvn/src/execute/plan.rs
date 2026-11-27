//! A sealed draw site owns resource shape; roots, arguments and query effects
//! belong to each invocation. Ordered sampled choices are bound at their byte cut.
use super::{Action, ImageUse, Pipeline, ShaderPacket, images};
use crate::{DescriptorMaterial, Error, TextureEffects, descriptor::Bound};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, Weak},
};
mod binding;
pub(super) use binding::Binding;
use binding::Ready;
mod interface;
pub(crate) mod lifetime;
mod local;
mod retention;
pub(crate) use retention::Cache;
mod stats;
use interface::Interface;
use local::Local;

#[derive(Clone, Default)]
pub struct LaunchPlan(Arc<Mutex<State>>);

#[derive(Clone)]
pub(super) struct WeakPlan(Weak<Mutex<State>>);
impl WeakPlan {
    pub fn upgrade(&self) -> Option<LaunchPlan> {
        self.0.upgrade().map(LaunchPlan)
    }
}

#[derive(Default)]
struct State {
    generated: VecDeque<Weak<super::GeneratedIdentity>>,
    binding: Weak<Ready>,
}

struct Admission<'a> {
    action: &'a Action,
    packet: &'a ShaderPacket,
    accesses: Option<&'a Arc<TextureEffects>>,
}

pub(super) struct Invocation {
    accesses: Arc<TextureEffects>,
    binding: Option<Arc<Ready>>,
}

impl LaunchPlan {
    pub fn new() -> Self {
        Self::default()
    }

    pub(super) fn downgrade(&self) -> WeakPlan {
        WeakPlan(Arc::downgrade(&self.0))
    }

    pub fn identity(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    pub(super) fn generated_state(
        &self,
        launch: &super::Launch,
    ) -> Option<Arc<super::GeneratedIdentity>> {
        let mut state = self.0.lock().unwrap();
        state.generated.retain(|row| row.strong_count() != 0);
        if let Some((at, identity)) = state
            .generated
            .iter()
            .enumerate()
            .filter_map(|(at, row)| Some((at, row.upgrade()?)))
            .find(|(_, identity)| identity.matches(launch))
        {
            state.generated.remove(at);
            state.generated.push_back(Arc::downgrade(&identity));
            return Some(identity);
        }
        let found = Arc::new(super::GeneratedIdentity::capture(launch)?);
        // The original plan nominates the proof. Tapes and invocations own
        // its actual native views and account for that ownership.
        if state.generated.len() == 4 {
            state.generated.pop_front();
        }
        state.generated.push_back(Arc::downgrade(&found));
        Some(found)
    }

    pub(super) fn prepare(
        plan: Option<&Self>,
        p: &Pipeline,
        packet: &ShaderPacket,
        action: &Action,
    ) -> Result<Invocation, Error> {
        stats::request(plan.is_some());
        let binding = if packet
            .materials
            .iter()
            .flatten()
            .any(|m| m.ordered_count() != 0)
        {
            stats::deferred();
            None
        } else {
            Some(Self::bind(plan, p, packet, action, None)?)
        };
        let accesses = binding.as_ref().map_or_else(
            || Local::effects(p, action),
            |binding| binding.accesses.clone(),
        );
        Ok(Invocation { accesses, binding })
    }

    fn bind(
        plan: Option<&Self>,
        p: &Pipeline,
        packet: &ShaderPacket,
        action: &Action,
        accesses: Option<&Arc<TextureEffects>>,
    ) -> Result<Arc<Ready>, Error> {
        let cache = plan.and_then(|_| device_cache(p));
        let Some(cache) = cache else {
            return Binding::build(p, packet, action, accesses);
        };
        let layouts = action.binding_layouts();
        // The working set or an admitted invocation owns this binding. Current
        // material, layout, targets and device schema still qualify the loan.
        if let Some(binding) = plan.and_then(|plan| plan.0.lock().unwrap().binding.upgrade())
            && binding
                .product
                .matches(p, &packet.materials, layouts, action)
                .is_ok()
        {
            stats::binding_hit(binding.product.interface.lends_schema(p));
            return Ok(binding);
        }
        let mut key = std::hash::DefaultHasher::new();
        use std::hash::{Hash, Hasher};
        (
            Local::key(p, action),
            Interface::key(p),
            layouts.map(crate::DescriptorLayout::launch_key),
        )
            .hash(&mut key);
        for material in packet.materials.iter().flatten() {
            material.launch_key().hash(&mut key);
        }
        let miss = std::cell::Cell::new(stats::BindingMiss::Empty);
        let binding = cache.binding(
            key.finish(),
            plan.map_or(0, Self::identity),
            Admission {
                action,
                packet,
                accesses,
            },
            |binding| match binding.matches(p, &packet.materials, layouts, action) {
                Ok(()) => {
                    stats::binding_hit(binding.interface.lends_schema(p));
                    true
                }
                Err(reason) => {
                    miss.set(reason);
                    false
                }
            },
            || {
                stats::binding_build(miss.get());
                Binding::build(p, packet, action, accesses)
            },
        )?;
        if let Some(plan) = plan {
            plan.0.lock().unwrap().binding = Arc::downgrade(&binding);
        }
        Ok(binding)
    }
}

fn device_cache(p: &Pipeline) -> Option<Arc<Cache>> {
    p.0.ctx.launch_cache.get().and_then(Weak::upgrade)
}

impl Invocation {
    pub(super) fn rebind(
        &self,
        plan: Option<&LaunchPlan>,
        p: &Pipeline,
        packet: &ShaderPacket,
        action: &Action,
    ) -> Result<Self, Error> {
        // Ordered resolution changes only read-only sampled rows. Attachment
        // effects remain with their original binding owner.
        Ok(Self {
            accesses: self.accesses.clone(),
            binding: Some(LaunchPlan::bind(
                plan,
                p,
                packet,
                action,
                Some(&self.accesses),
            )?),
        })
    }
    pub(super) fn accesses(&self) -> &Arc<TextureEffects> {
        &self.accesses
    }
    pub(super) fn images(&self) -> &[ImageUse] {
        self.binding.as_ref().map_or(&[], |b| &b.images)
    }
    pub(super) fn image_owner(&self) -> Option<&Arc<[ImageUse]>> {
        self.binding.as_ref().map(|b| &b.images)
    }
    pub(super) fn image_roles(&self) -> Option<&Arc<[super::ImageRole]>> {
        self.binding.as_ref().map(|b| &b.product.roles)
    }
    pub(super) fn attachment_stores(&self) -> crate::output::AttachmentStores {
        self.binding
            .as_ref()
            .map_or(Default::default(), |b| b.product.stores)
    }
    pub(super) fn shader_writes(&self) -> bool {
        self.binding
            .as_ref()
            .is_none_or(|b| b.product.shader_writes)
    }
    pub(super) fn bound(&self) -> Option<&Arc<Bound>> {
        self.binding.as_ref().and_then(|b| b.product.bound.as_ref())
    }

    pub(super) fn binding(&self) -> Option<&Arc<Binding>> {
        self.binding.as_ref().map(|b| &b.product)
    }
}
