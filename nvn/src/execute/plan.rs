//! A sealed draw site owns resource shape; roots, arguments and query effects
//! belong to each invocation. Ordered sampled choices are bound at their byte cut.
use super::{Action, ImageUse, Pipeline, ShaderPacket, buffers, images};
use crate::{DescriptorMaterial, Error, ResourceQuery, TextureEffects, descriptor::Bound};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, Weak},
};
mod inputs;
mod interface;
pub(crate) mod lifetime;
mod local;
mod retention;
mod stats;
use inputs::Inputs;
use interface::Interface;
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
    bindings: VecDeque<Entry<Binding>>,
    generated: VecDeque<Weak<super::GeneratedIdentity>>,
}

pub(super) struct Invocation {
    local: Arc<Local>,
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

    /// Only cached ownership is removed. Existing invocations keep their leases.
    pub fn clear(&self) {
        let retired = std::mem::take(&mut *self.0.lock().unwrap());
        drop(retired);
    }

    pub fn refers_to(&self, query: &impl ResourceQuery) -> bool {
        let state = self.0.lock().unwrap();
        state.local.iter().any(|e| e.value.refers_to(query))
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
            .chain(state.bindings.iter().map(|e| e.charge.bytes()))
            .fold(
                (
                    std::mem::size_of::<State>()
                        + state.generated.capacity()
                            * std::mem::size_of::<Weak<super::GeneratedIdentity>>(),
                    0,
                ),
                |(h, d), (a, b)| (h + a, d + b),
            )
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
        let local = if let Some(plan) = plan {
            let mut state = plan
                .0
                .lock()
                .map_err(|_| Error::Invalid("native launch plan poisoned"))?;
            if let Some(at) = state.local.iter().position(|e| e.value.matches(p, action)) {
                let value = touch(&mut state.local, at);
                stats::local_hit(value.lends_roles(p), false);
                value
            } else if let Some(value) = state.bindings.iter().find_map(|entry| {
                entry
                    .value
                    .local
                    .matches(p, action)
                    .then(|| entry.value.local.clone())
            }) {
                // The binding still owns the original product after the local
                // retention lane released it. Lend that same identity directly.
                stats::local_hit(value.lends_roles(p), true);
                value
            } else {
                stats::local_build();
                let value = Arc::new(Local::new(p, action));
                retain(&mut state.local, value.clone(), value.bytes(), 0, || {
                    value.watch(plan)
                });
                value
            }
        } else {
            Arc::new(Local::new(p, action))
        };
        // Exact current buffer operands belong to this invocation. Its packet
        // and action retain their admitted slices through physical completion.
        let inputs = Arc::new(Inputs::new(capture));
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
            let mut miss = stats::BindingMiss::Empty;
            if let Some(at) = state.bindings.iter().position(|e| {
                match e.value.matches(p, &packet.materials, layouts, &local) {
                    Ok(()) => true,
                    Err(reason) => {
                        miss = miss.max(reason);
                        false
                    }
                }
            }) {
                let value = touch(&mut state.bindings, at);
                stats::binding_hit(value.interface.lends_schema(p));
                return Ok(value);
            }
            stats::binding_build(miss);
            let value = Arc::new(Binding::new(p, packet, action, local)?);
            let heap = value.bound.as_ref().map_or(0, |b| b.retained_heap_bytes());
            retain(
                &mut state.bindings,
                value.clone(),
                value.bytes(),
                heap,
                || value.watch(plan),
            );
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
        local: &Arc<Local>,
    ) -> Result<(), stats::BindingMiss> {
        use stats::BindingMiss as M;
        if !self.interface.matches(p) {
            return Err(M::Schema);
        }
        if !Arc::ptr_eq(&self.local, local) {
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
    pub(super) fn accesses(&self) -> &Arc<TextureEffects> {
        &self.local.accesses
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
