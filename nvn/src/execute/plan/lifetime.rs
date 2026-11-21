//! Resource owners revoke cached shapes. Registrations belong to cached
//! variants, so eviction removes weak index rows as well as retained leases.
use super::*;
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Links(Arc<Mutex<Live>>);

#[derive(Default)]
struct Live {
    retired: bool,
    plans: HashMap<usize, (Weak<Mutex<State>>, usize)>,
}

pub(crate) struct Lease {
    owner: Weak<Mutex<Live>>,
    plan: usize,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        let mut live = owner.lock().unwrap();
        if let Some((_, count)) = live.plans.get_mut(&self.plan) {
            *count -= 1;
            if *count == 0 {
                live.plans.remove(&self.plan);
            }
        }
    }
}

impl Links {
    fn watch(&self, plan: &LaunchPlan) -> Option<Lease> {
        let mut live = self.0.lock().unwrap();
        if live.retired {
            return None;
        }
        let id = plan.identity();
        live.plans
            .entry(id)
            .or_insert_with(|| (Arc::downgrade(&plan.0), 0))
            .1 += 1;
        Some(Lease {
            owner: Arc::downgrade(&self.0),
            plan: id,
        })
    }

    pub(crate) fn retire(&self) {
        let plans = {
            let mut live = self.0.lock().unwrap();
            live.retired = true;
            std::mem::take(&mut live.plans)
        };
        // Cold admission takes plan -> resource. Never invert those locks.
        for plan in plans.into_values().filter_map(|(p, _)| p.upgrade()) {
            LaunchPlan(plan).clear();
        }
    }
}

impl Local {
    pub(super) fn watch(&self, plan: &LaunchPlan) -> Option<Vec<Lease>> {
        self.accesses
            .iter()
            .map(|a| a.surface.0.plans.watch(plan))
            .collect()
    }
}

impl Inputs {
    pub(super) fn watch(&self, plan: &LaunchPlan) -> Option<Vec<Lease>> {
        self.rows
            .iter()
            .map(|(range, _)| range.span.buffer.plans.watch(plan))
            .collect()
    }
}

impl Binding {
    pub(super) fn watch(&self, plan: &LaunchPlan) -> Option<Vec<Lease>> {
        let mut leases = self.local.watch(plan)?;
        for image in self.images.iter() {
            leases.push(image.surface.0.plans.watch(plan)?);
        }
        for material in self.materials.iter() {
            leases.extend(material.watch_launch_plan(plan)?);
        }
        Some(leases)
    }
}

impl LaunchPlan {
    pub(crate) fn watch_buffer(&self, slice: &crate::PhysicalSlice) -> Option<Lease> {
        slice.span.buffer.plans.watch(self)
    }
}

impl crate::Pool {
    /// Retire cached input shapes at the original guest pool lifetime cut.
    /// Existing submissions and admitted invocations retain their own leases.
    pub fn retire_launch_plans(&self) {
        self.0.plans.retire();
    }
}

impl crate::Surface {
    /// Retire cached bind/attachment shapes for this physical image incarnation.
    pub fn retire_launch_plans(&self) {
        self.0.plans.retire();
    }
}
