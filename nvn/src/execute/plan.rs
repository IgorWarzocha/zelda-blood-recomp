//! A sealed draw site owns resource shape; roots, arguments and query effects
//! belong to each invocation. Ordered sampled choices are bound at their byte cut.
use super::{Action, ImageUse, Pipeline, ShaderPacket, buffers, images};
use crate::{DescriptorMaterial, Error, TextureEffects, descriptor::Bound};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, Weak},
};
mod inputs;
mod interface;
pub(crate) mod lifetime;
mod local;
mod retention;
pub(crate) use retention::Cache;
mod stats;
use inputs::Inputs;
use interface::Interface;
use local::Local;
use retention::{Key, Product};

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
}

pub(super) struct Invocation {
    local: Arc<Local>,
    accesses: Arc<TextureEffects>,
    inputs: Arc<Inputs>,
    binding: Option<Arc<Binding>>,
}

pub(super) struct Binding {
    interface: Interface,
    materials: Arc<[DescriptorMaterial]>,
    layouts: Option<crate::DescriptorLayout>,
    local: Arc<Local>,
    pub bound: Option<Arc<Bound>>,
    pub images: Arc<[ImageUse]>,
    stores: crate::output::AttachmentStores,
    shader_writes: bool,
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
        capture: buffers::Capture,
    ) -> Result<Invocation, Error> {
        stats::request(plan.is_some());
        let cache = plan.and_then(|_| device_cache(p));
        let site = plan.map_or(0, LaunchPlan::identity);
        let local_key = cache.as_ref().map_or(0, |_| Local::key(p, action));
        let (local, built) = if let Some(cache) = &cache {
            cache.product(
                Key::Local(local_key),
                site,
                action,
                |product| match product {
                    Product::Local(local) if local.matches(p, action) => {
                        stats::local_hit(local.lends_roles(p), false);
                        Some((local.clone(), None))
                    }
                    _ => None,
                },
                || {
                    stats::local_build();
                    let (local, effects) = Local::new(p, action);
                    let value = Arc::new(local);
                    Ok(((value.clone(), Some(effects)), Product::Local(value)))
                },
            )?
        } else {
            let (local, effects) = Local::new(p, action);
            (Arc::new(local), Some(effects))
        };
        let accesses = match built {
            Some(effects) => effects,
            None => local.effects()?,
        };
        // Exact current buffer operands belong to this invocation. Its packet
        // and action retain their admitted slices through physical completion.
        let inputs = Arc::new(Inputs::new(capture));
        let binding = if packet.materials.iter().any(|m| m.ordered_count() != 0) {
            stats::deferred();
            None
        } else {
            Some(Self::bind(
                cache.as_deref(),
                site,
                local_key,
                p,
                packet,
                action,
                local.clone(),
            )?)
        };
        Ok(Invocation {
            local,
            accesses,
            inputs,
            binding,
        })
    }

    fn bind(
        cache: Option<&Cache>,
        site: usize,
        local_key: u64,
        p: &Pipeline,
        packet: &ShaderPacket,
        action: &Action,
        local: Arc<Local>,
    ) -> Result<Arc<Binding>, Error> {
        let Some(cache) = cache else {
            return Ok(Arc::new(Binding::new(p, packet, action, local)?));
        };
        let layouts = action.binding_layouts();
        let mut key = std::hash::DefaultHasher::new();
        use std::hash::{Hash, Hasher};
        (
            local_key,
            Interface::key(p),
            layouts.map(crate::DescriptorLayout::launch_key),
        )
            .hash(&mut key);
        for material in packet.materials.iter() {
            material.launch_key().hash(&mut key);
        }
        let miss = std::cell::Cell::new(stats::BindingMiss::Empty);
        cache.product(
            Key::Binding(key.finish()),
            site,
            action,
            |product| match product {
                Product::Binding(binding) => {
                    match binding.matches(p, &packet.materials, layouts, action, &local) {
                        Ok(()) => {
                            stats::binding_hit(binding.interface.lends_schema(p));
                            Some(binding.clone())
                        }
                        Err(reason) => {
                            miss.set(reason);
                            None
                        }
                    }
                }
                _ => None,
            },
            || {
                stats::binding_build(miss.get());
                let value = Arc::new(Binding::new(p, packet, action, local.clone())?);
                Ok((value.clone(), Product::Binding(value)))
            },
        )
    }
}

fn device_cache(p: &Pipeline) -> Option<Arc<Cache>> {
    p.0.ctx.launch_cache.get().and_then(Weak::upgrade)
}

impl Binding {
    fn new(
        p: &Pipeline,
        packet: &ShaderPacket,
        action: &Action,
        local: Arc<Local>,
    ) -> Result<Self, Error> {
        let (images, stores) = images::collect(p, packet, action);
        let shader_writes = images.iter().any(|u| u.writes() && !u.attachment_only);
        Ok(Self {
            interface: Interface::new(p),
            materials: packet.materials.clone(),
            layouts: action.binding_layouts().cloned(),
            bound: p.bind(&packet.materials, action.binding_layouts())?,
            images,
            stores,
            shader_writes,
            local,
        })
    }

    fn matches(
        &self,
        p: &Pipeline,
        materials: &[DescriptorMaterial],
        layouts: Option<&crate::DescriptorLayout>,
        action: &Action,
        local: &Arc<Local>,
    ) -> Result<(), stats::BindingMiss> {
        use stats::BindingMiss as M;
        if !self.interface.matches(p) {
            return Err(M::Schema);
        }
        if !Arc::ptr_eq(&self.local, local) && !self.local.matches(p, action) {
            return Err(M::Targets);
        }
        if self.layouts.as_ref() != layouts {
            return Err(M::Layout);
        }
        if self.materials.len() != materials.len()
            || !self
                .materials
                .iter()
                .zip(materials)
                .all(|(a, b)| a.same_bindings(b))
        {
            return Err(M::Rows);
        }
        Ok(())
    }

    fn bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.local.bytes()
            + self
                .materials
                .iter()
                .map(DescriptorMaterial::retained_metadata_bytes)
                .sum::<usize>()
            + std::mem::size_of_val(self.images.as_ref())
            + std::mem::size_of_val(self.materials.as_ref())
            + self
                .layouts
                .as_ref()
                .map_or(0, |l| std::mem::size_of_val(l.as_ref()))
    }
}

impl Invocation {
    pub(super) fn rebind(
        &self,
        plan: Option<&LaunchPlan>,
        p: &Pipeline,
        packet: &ShaderPacket,
        action: &Action,
    ) -> Result<Self, Error> {
        // Ordered resolution changes only read-only sampled rows. The exact
        // admitted buffer operands and attachment effects remain this invocation's.
        let cache = plan.and_then(|_| device_cache(p));
        let site = plan.map_or(0, LaunchPlan::identity);
        Ok(Self {
            local: self.local.clone(),
            accesses: self.accesses.clone(),
            inputs: self.inputs.clone(),
            binding: Some(LaunchPlan::bind(
                cache.as_deref(),
                site,
                Local::key(p, action),
                p,
                packet,
                action,
                self.local.clone(),
            )?),
        })
    }
    pub(super) fn accesses(&self) -> &Arc<TextureEffects> {
        &self.accesses
    }
    pub(super) fn buffers(&self) -> &Arc<[crate::hazards::Use]> {
        &self.inputs.uses
    }
    pub(super) fn images(&self) -> &[ImageUse] {
        self.binding.as_ref().map_or(&[], |b| &b.images)
    }
    pub(super) fn attachment_stores(&self) -> crate::output::AttachmentStores {
        self.binding
            .as_ref()
            .map_or(Default::default(), |b| b.stores)
    }
    pub(super) fn shader_writes(&self) -> bool {
        self.inputs.shader_writes || self.binding.as_ref().is_none_or(|b| b.shader_writes)
    }
    pub(super) fn bound(&self) -> Option<&Arc<Bound>> {
        self.binding.as_ref().and_then(|b| b.bound.as_ref())
    }

    pub(super) fn binding(&self) -> Option<&Arc<Binding>> {
        self.binding.as_ref()
    }
}
