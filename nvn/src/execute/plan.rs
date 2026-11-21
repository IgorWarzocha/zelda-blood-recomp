//! A sealed draw site owns resource shape; roots, arguments and query effects
//! belong to each invocation. Ordered sampled choices are bound at their byte cut.
use super::{Action, ImageUse, Pipeline, ShaderPacket, buffers, images};
use crate::{DescriptorMaterial, Error, ResourceQuery, TextureAccess, descriptor::Bound};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, Weak},
};
mod inputs;
pub(crate) mod lifetime;
mod local;
mod retention;
mod stats;
use inputs::Inputs;
use local::Local;
use retention::{Entry, retain};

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
    local: VecDeque<Entry<Local>>,
    inputs: VecDeque<Entry<Inputs>>,
    bindings: VecDeque<Entry<Binding>>,
}

pub(super) struct Invocation {
    local: Arc<Local>,
    inputs: Arc<Inputs>,
    binding: Option<Arc<Binding>>,
}

pub(super) struct Binding {
    pipeline: Pipeline,
    materials: Arc<[DescriptorMaterial]>,
    layouts: Option<Arc<[crate::BindingLayout]>>,
    local: Arc<Local>,
    pub bound: Option<Arc<Bound>>,
    pub images: Arc<[ImageUse]>,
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

    /// Only cached ownership is removed. Existing invocations keep their leases.
    pub fn clear(&self) {
        let retired = std::mem::take(&mut *self.0.lock().unwrap());
        drop(retired);
    }

    pub fn refers_to(&self, query: &impl ResourceQuery) -> bool {
        let state = self.0.lock().unwrap();
        state.local.iter().any(|e| e.value.refers_to(query))
            || state.inputs.iter().any(|e| e.value.refers_to(query))
            || state.bindings.iter().any(|e| e.value.refers_to(query))
    }

    /// Conservative private cache charge; shared resource allocations are owned
    /// by their original receipts. Heap bytes include implementation reservations.
    pub fn retained_bytes(&self) -> (usize, u64) {
        let state = self.0.lock().unwrap();
        state
            .local
            .iter()
            .map(|e| e.charge.bytes())
            .chain(state.inputs.iter().map(|e| e.charge.bytes()))
            .chain(state.bindings.iter().map(|e| e.charge.bytes()))
            .fold((std::mem::size_of::<State>(), 0), |(h, d), (a, b)| {
                (h + a, d + b)
            })
    }

    pub(super) fn prepare(
        plan: Option<&Self>,
        p: &Pipeline,
        packet: &ShaderPacket,
        action: &Action,
    ) -> Result<Invocation, Error> {
        stats::request(plan.is_some());
        let (local, inputs) = if let Some(plan) = plan {
            let mut state = plan
                .0
                .lock()
                .map_err(|_| Error::Invalid("native launch plan poisoned"))?;
            let local =
                if let Some(at) = state.local.iter().position(|e| e.value.matches(p, action)) {
                    stats::local_hit();
                    touch(&mut state.local, at)
                } else {
                    stats::local_build();
                    let value = Arc::new(Local::new(p, action));
                    if let Some(links) = value.watch(plan) {
                        retain(&mut state.local, value.clone(), value.bytes(), 0, links);
                    }
                    value
                };
            let inputs = if let Some(at) = state
                .inputs
                .iter()
                .position(|e| e.value.matches(p, packet, action))
            {
                stats::input_hit();
                touch(&mut state.inputs, at)
            } else {
                stats::input_build();
                let value = Arc::new(Inputs::new(p, packet, action));
                if let Some(links) = value.watch(plan) {
                    retain(&mut state.inputs, value.clone(), value.bytes(), 0, links);
                }
                value
            };
            (local, inputs)
        } else {
            (
                Arc::new(Local::new(p, action)),
                Arc::new(Inputs::new(p, packet, action)),
            )
        };
        let binding = if packet.materials.iter().any(|m| m.ordered_count() != 0) {
            stats::deferred();
            None
        } else {
            Some(Self::bind(plan, p, packet, action, local.clone())?)
        };
        Ok(Invocation {
            local,
            inputs,
            binding,
        })
    }

    fn bind(
        plan: Option<&Self>,
        p: &Pipeline,
        packet: &ShaderPacket,
        action: &Action,
        local: Arc<Local>,
    ) -> Result<Arc<Binding>, Error> {
        let layouts = action.binding_layouts();
        if let Some(plan) = plan {
            let mut state = plan
                .0
                .lock()
                .map_err(|_| Error::Invalid("native launch plan poisoned"))?;
            if let Some(at) = state
                .bindings
                .iter()
                .position(|e| e.value.matches(p, &packet.materials, layouts, &local))
            {
                stats::binding_hit();
                return Ok(touch(&mut state.bindings, at));
            }
            stats::binding_build();
            let value = Arc::new(Binding::new(p, packet, action, local)?);
            let heap = value.bound.as_ref().map_or(0, |b| b.retained_heap_bytes());
            if let Some(links) = value.watch(plan) {
                retain(
                    &mut state.bindings,
                    value.clone(),
                    value.bytes(),
                    heap,
                    links,
                );
            }
            Ok(value)
        } else {
            Ok(Arc::new(Binding::new(p, packet, action, local)?))
        }
    }
}

fn touch<T>(entries: &mut VecDeque<Entry<T>>, at: usize) -> Arc<T> {
    let entry = entries.remove(at).unwrap();
    let value = entry.value.clone();
    entries.push_back(entry);
    value
}

impl Binding {
    fn new(
        p: &Pipeline,
        packet: &ShaderPacket,
        action: &Action,
        local: Arc<Local>,
    ) -> Result<Self, Error> {
        let images = images::collect(p, packet, action);
        let shader_writes = images.iter().any(|u| u.writes() && !u.attachment_only);
        Ok(Self {
            pipeline: p.clone(),
            materials: packet.materials.clone(),
            layouts: action.binding_layouts().cloned(),
            bound: p.bind(&packet.materials, action.binding_layouts())?,
            images,
            shader_writes,
            local,
        })
    }

    fn matches(
        &self,
        p: &Pipeline,
        materials: &[DescriptorMaterial],
        layouts: Option<&Arc<[crate::BindingLayout]>>,
        local: &Arc<Local>,
    ) -> bool {
        Arc::ptr_eq(&self.pipeline.0, &p.0)
            && Arc::ptr_eq(&self.local, local)
            && self.layouts.as_deref() == layouts.map(|v| v.as_ref())
            && self.materials.len() == materials.len()
            && self
                .materials
                .iter()
                .zip(materials)
                .all(|(a, b)| a.same_bindings(b))
    }

    fn refers_to(&self, query: &impl ResourceQuery) -> bool {
        self.local.refers_to(query) || self.materials.iter().any(|m| query.material(m))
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
        Ok(Self {
            local: self.local.clone(),
            inputs: self.inputs.clone(),
            binding: Some(LaunchPlan::bind(
                plan,
                p,
                packet,
                action,
                self.local.clone(),
            )?),
        })
    }
    pub(super) fn accesses(&self) -> &Arc<[TextureAccess]> {
        &self.local.accesses
    }
    pub(super) fn buffers(&self) -> &[crate::hazards::Use] {
        &self.inputs.uses
    }
    pub(super) fn images(&self) -> &[ImageUse] {
        self.binding.as_ref().map_or(&[], |b| &b.images)
    }
    pub(super) fn shader_writes(&self) -> bool {
        self.inputs.shader_writes || self.binding.as_ref().is_none_or(|b| b.shader_writes)
    }
    pub(super) fn bound(&self) -> Option<&Arc<Bound>> {
        self.binding.as_ref().and_then(|b| b.bound.as_ref())
    }
}
