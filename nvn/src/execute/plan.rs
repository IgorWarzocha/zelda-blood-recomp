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
pub(crate) mod provenance;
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

    fn matches(&self, plan: &LaunchPlan) -> bool {
        // The weak owner holds this allocation even after its State dies.
        std::ptr::eq(self.0.as_ptr(), Arc::as_ptr(&plan.0))
    }
}

#[derive(Default)]
struct State {
    generated: VecDeque<Weak<super::GeneratedIdentity>>,
    binding: Weak<Ready>,
}

struct Admission<'a> {
    packet: &'a ShaderPacket,
    accesses: Option<&'a Arc<TextureEffects>>,
}

type BindingLoan = (Arc<Ready>, Option<provenance::Sample>);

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
    ) -> Result<(Invocation, Option<provenance::Sample>), Error> {
        stats::request(plan.is_some(), p);
        let (binding, sample) = if packet
            .materials
            .iter()
            .flatten()
            .any(|m| m.ordered_count() != 0)
        {
            stats::deferred();
            (None, None)
        } else {
            let (binding, sample) = Self::bind(plan, p, packet, action, None)?;
            (Some(binding), sample)
        };
        let accesses = binding.as_ref().map_or_else(
            || Local::effects(p, action),
            |binding| binding.accesses.clone(),
        );
        Ok((Invocation { accesses, binding }, sample))
    }

    fn bind(
        plan: Option<&Self>,
        p: &Pipeline,
        packet: &ShaderPacket,
        action: &Action,
        accesses: Option<&Arc<TextureEffects>>,
    ) -> Result<BindingLoan, Error> {
        let Some((plan, cache)) = plan.and_then(|site| Some((site, device_cache(p)?))) else {
            return Binding::build(p, packet, action, accesses).map(|binding| (binding, None));
        };
        if provenance::enabled() {
            return plan.bind_traced(&cache, p, Admission { packet, accesses }, action);
        }
        plan.bind_cached(&cache, p, Admission { packet, accesses }, action, None)
            .map(|binding| (binding, None))
    }

    #[cold]
    fn bind_traced(
        &self,
        cache: &Cache,
        p: &Pipeline,
        admission: Admission<'_>,
        action: &Action,
    ) -> Result<BindingLoan, Error> {
        let mut visit = provenance::Visit::begin(self, admission.accesses.is_some());
        let result = self.bind_cached(cache, p, admission, action, visit.as_mut());
        let sample = visit.and_then(|visit| visit.finish(&result));
        result.map(|binding| (binding, sample))
    }

    fn bind_cached(
        &self,
        cache: &Cache,
        p: &Pipeline,
        Admission { packet, accesses }: Admission<'_>,
        action: &Action,
        mut visit: Option<&mut provenance::Visit>,
    ) -> Result<Arc<Ready>, Error> {
        let layouts = action.binding_layouts();
        // The working set or an admitted invocation owns this binding. Current
        // material, layout, targets and device schema still qualify the loan.
        let current = {
            let site = self.0.lock().unwrap();
            let current = site.binding.upgrade();
            if current.is_none()
                && let Some(visit) = visit.as_deref_mut()
            {
                visit.fast = if Weak::ptr_eq(&site.binding, &Weak::new()) {
                    provenance::Check::Absent
                } else {
                    provenance::Check::ExpiredWrapper
                };
            }
            current
        };
        if let Some(binding) = current {
            let outcome = binding
                .product
                .matches(p, &packet.materials, layouts, action);
            if let Some(visit) = visit.as_deref_mut() {
                visit.fast.observed(&binding.product, 0, outcome);
            }
            if outcome.is_ok() {
                if let Some(visit) = visit {
                    visit.loan = "live_wrapper";
                }
                stats::binding_hit(&binding.product.interface, p);
                return Ok(binding);
            }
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
            self,
            Admission { packet, accesses },
            |binding| match binding.matches(p, &packet.materials, layouts, action) {
                Ok(()) => {
                    stats::binding_hit(&binding.interface, p);
                    Ok(())
                }
                Err(reason) => {
                    miss.set(reason);
                    Err(reason)
                }
            },
            || {
                stats::binding_build(miss.get());
                Binding::build(p, packet, action, accesses)
            },
            visit,
        )?;
        self.0.lock().unwrap().binding = Arc::downgrade(&binding);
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
    ) -> Result<(Self, Option<provenance::Sample>), Error> {
        // Ordered resolution changes only read-only sampled rows. Attachment
        // effects remain with their original binding owner.
        let (binding, sample) = LaunchPlan::bind(plan, p, packet, action, Some(&self.accesses))?;
        Ok((
            Self {
                accesses: self.accesses.clone(),
                binding: Some(binding),
            },
            sample,
        ))
    }
    pub(super) fn accesses(&self) -> &Arc<TextureEffects> {
        &self.accesses
    }
    pub(super) fn images(&self) -> &[ImageUse] {
        self.binding.as_ref().map_or(&[], |b| b.images.as_slice())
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
