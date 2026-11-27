//! A sealed draw site owns resource shape; roots, arguments and query effects
//! belong to each invocation. Ordered sampled choices are bound at their byte cut.
use super::{Action, ImageUse, Pipeline, ShaderPacket, images};
use crate::{DescriptorMaterial, Error, TextureEffects, descriptor::Bound};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, Weak},
};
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
    binding: Weak<Binding>,
}

pub(super) struct Invocation {
    accesses: Arc<TextureEffects>,
    binding: Option<Arc<Binding>>,
}

pub(super) struct Binding {
    interface: Interface,
    materials: [Option<DescriptorMaterial>; 8],
    layouts: Option<crate::DescriptorLayout>,
    local: Local,
    // These effects reference only the same attachment/rate surfaces already
    // retained by images. They share this binding's original budget and lifetime.
    accesses: Arc<TextureEffects>,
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
    ) -> Result<Arc<Binding>, Error> {
        let probe = accesses.is_some()
            && platform::frame_trace::ordered_material_probe_active()
            && packet
                .materials
                .iter()
                .flatten()
                .any(DescriptorMaterial::ordered_probe_join);
        let start = probe.then(platform::frame_trace::now_ns);
        let report = |route| {
            let Some(start) = start else { return };
            let elapsed = platform::frame_trace::now_ns().saturating_sub(start);
            let materials = packet
                .materials
                .each_ref()
                .map(|material| material.as_ref().map(DescriptorMaterial::identity));
            platform::frame_trace::event(
                "nvn_ordered_material_owners",
                format_args!(
                    "edge=bind materials={materials:?} route={route} plan={:?} pipeline={} bind_ns={elapsed}",
                    plan.map(Self::identity),
                    p.identity(),
                ),
            );
        };
        let cache = plan.and_then(|_| device_cache(p));
        let Some(cache) = cache else {
            let binding = Arc::new(Binding::new(p, packet, action, accesses)?);
            report("uncached-build");
            return Ok(binding);
        };
        let layouts = action.binding_layouts();
        // The working set or an admitted invocation owns this binding. Current
        // material, layout, targets and device schema still qualify the loan.
        if let Some(binding) = plan.and_then(|plan| plan.0.lock().unwrap().binding.upgrade())
            && binding
                .matches(p, &packet.materials, layouts, action)
                .is_ok()
        {
            stats::binding_hit(binding.interface.lends_schema(p));
            report("plan-lend");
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
        let built = std::cell::Cell::new(false);
        let binding = cache.binding(
            key.finish(),
            plan.map_or(0, Self::identity),
            action,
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
                if probe {
                    built.set(true);
                }
                stats::binding_build(miss.get());
                Ok(Arc::new(Binding::new(p, packet, action, accesses)?))
            },
        )?;
        if let Some(plan) = plan {
            plan.0.lock().unwrap().binding = Arc::downgrade(&binding);
        }
        report(if built.get() {
            "shared-build"
        } else {
            "shared-lend"
        });
        Ok(binding)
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
        accesses: Option<&Arc<TextureEffects>>,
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
            local: Local::new(p, action),
            accesses: accesses
                .cloned()
                .unwrap_or_else(|| Local::effects(p, action)),
        })
    }

    fn matches(
        &self,
        p: &Pipeline,
        materials: &[Option<DescriptorMaterial>; 8],
        layouts: Option<&crate::DescriptorLayout>,
        action: &Action,
    ) -> Result<(), stats::BindingMiss> {
        use stats::BindingMiss as M;
        if !self.interface.matches(p) {
            return Err(M::Schema);
        }
        if !self.local.matches(p, action) {
            return Err(M::Targets);
        }
        if self.layouts.as_ref() != layouts {
            return Err(M::Layout);
        }
        if !self
            .materials
            .iter()
            .zip(materials)
            .all(|(a, b)| match (a, b) {
                (Some(a), Some(b)) => a.same_bindings(b),
                (None, None) => true,
                _ => false,
            })
        {
            return Err(M::Rows);
        }
        Ok(())
    }

    fn bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.local.metadata_bytes()
            + self.accesses.retained_metadata_bytes()
            + self
                .materials
                .iter()
                .flatten()
                .map(DescriptorMaterial::retained_metadata_bytes)
                .sum::<usize>()
            + std::mem::size_of_val(self.images.as_ref())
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
    pub(super) fn attachment_stores(&self) -> crate::output::AttachmentStores {
        self.binding
            .as_ref()
            .map_or(Default::default(), |b| b.stores)
    }
    pub(super) fn shader_writes(&self) -> bool {
        self.binding.as_ref().is_none_or(|b| b.shader_writes)
    }
    pub(super) fn bound(&self) -> Option<&Arc<Bound>> {
        self.binding.as_ref().and_then(|b| b.bound.as_ref())
    }

    pub(super) fn binding(&self) -> Option<&Arc<Binding>> {
        self.binding.as_ref()
    }
}
