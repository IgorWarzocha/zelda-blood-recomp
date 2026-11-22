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

/// One cached product needs one revocation link per original resource owner.
pub(crate) struct Watch<'a> {
    plan: &'a LaunchPlan,
    leases: Vec<Lease>,
    requests: usize,
}

impl<'a> Watch<'a> {
    fn new(plan: &'a LaunchPlan) -> Self {
        Self {
            plan,
            leases: Vec::new(),
            requests: 0,
        }
    }

    fn add(&mut self, owner: &Links) -> Option<()> {
        self.requests += 1;
        if self
            .leases
            .iter()
            .any(|lease| lease.owner.as_ptr() == Arc::as_ptr(&owner.0))
        {
            return Some(());
        }
        self.leases.push(owner.watch(self.plan)?);
        Some(())
    }

    pub(crate) fn buffer(&mut self, slice: &crate::PhysicalSlice) -> Option<()> {
        self.add(&slice.span.buffer.plans)
    }

    fn image(&mut self, image: &crate::Surface) -> Option<()> {
        self.add(&image.0.plans)
    }

    fn finish(self) -> Vec<Lease> {
        stats::watch_owners(self.requests, self.leases.len());
        self.leases
    }
}

impl Local {
    fn watch_into(&self, watch: &mut Watch<'_>) -> Option<()> {
        for access in self.accesses.accesses() {
            watch.image(&access.surface)?;
        }
        Some(())
    }

    pub(super) fn watch(&self, plan: &LaunchPlan) -> Option<Vec<Lease>> {
        let mut watch = Watch::new(plan);
        self.watch_into(&mut watch)?;
        Some(watch.finish())
    }
}

impl Binding {
    pub(super) fn watch(&self, plan: &LaunchPlan) -> Option<Vec<Lease>> {
        let mut watch = Watch::new(plan);
        self.local.watch_into(&mut watch)?;
        for image in self.images.iter() {
            watch.image(&image.surface)?;
        }
        for material in self.materials.iter() {
            material.watch_launch_plan(&mut watch)?;
        }
        Some(watch.finish())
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
