//! A sealed draw site owns resource shape; roots, arguments and query effects
//! belong to each invocation. Ordered sampled choices are bound at their byte cut.
use super::{Action, ImageUse, Pipeline, ShaderPacket, images};
use crate::{DescriptorMaterial, Draw, Error, TextureEffectRows, descriptor::Bound};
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
pub(crate) use local::Local;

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
    bindings: VecDeque<Weak<Ready>>,
    local: Weak<Local>,
}

struct Admission<'a> {
    site: &'a LaunchPlan,
    pipeline: &'a Pipeline,
    packet: &'a ShaderPacket,
    action: &'a Action,
    local: Option<&'a Arc<Local>>,
}

impl Admission<'_> {
    fn local(&self) -> Arc<Local> {
        self.local
            .cloned()
            .unwrap_or_else(|| self.site.local(self.pipeline, self.action))
    }

    fn matches(&self, binding: &Binding) -> Result<(), stats::BindingMiss> {
        binding.matches(
            self.pipeline,
            &self.packet.materials,
            self.action.binding_layouts(),
            self.action,
        )
    }
}

type BindingLoan = (Arc<Ready>, Option<provenance::Sample>);

pub(super) struct Invocation {
    local: Arc<Local>,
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
        let (local, binding, sample) = if packet
            .materials
            .iter()
            .flatten()
            .any(|m| m.ordered_count() != 0)
        {
            stats::deferred();
            let local =
                plan.map_or_else(|| Local::capture(p, action), |site| site.local(p, action));
            (local, None, None)
        } else {
            let (binding, sample) = Self::bind(plan, p, packet, action, None)?;
            (binding.product.local.clone(), Some(binding), sample)
        };
        Ok((Invocation { local, binding }, sample))
    }

    fn local(&self, p: &Pipeline, action: &Action) -> Arc<Local> {
        if !matches!(action, Action::Draw(_)) {
            return Local::capture(p, action);
        }
        let prior = self.0.lock().unwrap().local.upgrade();
        if let Some(prior) = prior.filter(|prior| prior.matches(p, action)) {
            stats::local_effect(true);
            return prior;
        }
        let recipe = Local::capture(p, action);
        self.0.lock().unwrap().local = Arc::downgrade(&recipe);
        stats::local_effect(false);
        recipe
    }

    fn bind(
        plan: Option<&Self>,
        p: &Pipeline,
        packet: &ShaderPacket,
        action: &Action,
        local: Option<&Arc<Local>>,
    ) -> Result<BindingLoan, Error> {
        let Some((plan, cache)) = plan.and_then(|site| Some((site, device_cache(p)?))) else {
            return Binding::build(p, packet, action, || {
                local.cloned().unwrap_or_else(|| {
                    plan.map_or_else(|| Local::capture(p, action), |site| site.local(p, action))
                })
            })
            .map(|binding| (binding, None));
        };
        let admission = Admission {
            site: plan,
            pipeline: p,
            packet,
            action,
            local,
        };
        if provenance::enabled() {
            return plan.bind_traced(&cache, admission);
        }
        plan.bind_cached(&cache, admission, None)
            .map(|binding| (binding, None))
    }

    #[cold]
    fn bind_traced(&self, cache: &Cache, admission: Admission<'_>) -> Result<BindingLoan, Error> {
        let mut visit = provenance::Visit::begin(self, admission.local.is_some());
        let result = self.bind_cached(cache, admission, visit.as_mut());
        let sample = visit.and_then(|visit| visit.finish(&result));
        result.map(|binding| (binding, sample))
    }

    fn bind_cached(
        &self,
        cache: &Cache,
        admission: Admission<'_>,
        mut visit: Option<&mut provenance::Visit<'_>>,
    ) -> Result<Arc<Ready>, Error> {
        let Admission {
            pipeline: p,
            packet,
            action,
            ..
        } = admission;
        let layouts = action.binding_layouts();
        // The working set or an admitted invocation owns this binding. Current
        // material, layout, targets and device schema still qualify the loan.
        let candidates: [Option<Arc<Ready>>; 4] = {
            let mut site = self.0.lock().unwrap();
            let mut out: [Option<Arc<Ready>>; 4] = Default::default();
            let mut count = 0;
            let mut had_expired = false;
            site.bindings.retain(|weak| {
                if let Some(binding) = weak.upgrade() {
                    if count < out.len() {
                        out[count] = Some(binding);
                        count += 1;
                    }
                    true
                } else {
                    had_expired = true;
                    false
                }
            });
            if count == 0
                && let Some(visit) = visit.as_deref_mut()
            {
                visit.fast = if had_expired {
                    provenance::Check::ExpiredWrapper
                } else {
                    provenance::Check::Absent
                };
            }
            out
        };
        for binding in candidates.into_iter().flatten() {
            let outcome = admission.matches(&binding.product);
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
        #[derive(Default)]
        struct FastHash(u64);
        impl std::hash::Hasher for FastHash {
            #[inline]
            fn write(&mut self, bytes: &[u8]) {
                for &b in bytes {
                    self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
                }
            }
            #[inline]
            fn write_u64(&mut self, i: u64) {
                self.0 = (self.0 ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
            }
            #[inline]
            fn write_usize(&mut self, i: usize) {
                self.write_u64(i as u64);
            }
            #[inline]
            fn finish(&self) -> u64 {
                self.0 ^ (self.0 >> 32)
            }
        }
        let mut key = FastHash::default();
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
        let binding = cache.binding(key.finish(), admission, visit)?;
        let mut site = self.0.lock().unwrap();
        let weak = Arc::downgrade(&binding);
        site.bindings
            .retain(|old| old.strong_count() != 0 && !old.ptr_eq(&weak));
        if site.bindings.len() == 4 {
            site.bindings.pop_back();
        }
        site.bindings.push_front(weak);
        site.local = Arc::downgrade(&binding.product.local);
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
        let (binding, sample) = LaunchPlan::bind(plan, p, packet, action, Some(&self.local))?;
        Ok((
            Self {
                local: self.local.clone(),
                binding: Some(binding),
            },
            sample,
        ))
    }
    pub(super) fn accesses<'a>(&'a self, draw: Option<&'a Draw>) -> Option<TextureEffectRows<'a>> {
        let draw = draw?;
        (!self.local.is_empty()).then(|| TextureEffectRows::attachment(&self.local, draw))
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
