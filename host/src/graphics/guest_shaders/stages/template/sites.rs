//! Qualified variants belong to one original recorder ordinal. Shared immutable
//! StageTemplates never own a mutable publication site.
use super::*;
use std::{collections::VecDeque, sync::atomic::Ordering::Relaxed};

pub(in crate::graphics) struct StageProcedure {
    pub program: Arc<StageTemplate>,
    pub site: StageSite,
}

#[derive(Default)]
pub(in crate::graphics) struct StageProcedures(VecDeque<Arc<StageProcedure>>);

impl StageProcedures {
    // Original recorder ordinals can change source/IO across Begin generations.
    // Bound optional local variants; all physical data still shares the existing
    // globally bounded publication store, with ordinary completion leases.
    const VARIANTS: usize = 4;

    pub fn sites(&self) -> impl Iterator<Item = StageSite> + '_ {
        self.0.iter().map(|owner| owner.site.clone())
    }

    pub fn knows_source(&self, source: &Arc<n::Source>) -> bool {
        self.0
            .iter()
            .any(|owner| Arc::ptr_eq(&owner.program.source, source))
    }

    pub fn lend(
        &mut self,
        source: &Arc<n::Source>,
        graphics: Option<&Arc<GraphicsInterface>>,
    ) -> Option<Arc<StageProcedure>> {
        let index = self
            .0
            .iter()
            .position(|owner| owner.program.qualifies(source, graphics))?;
        let owner = self.0[index].clone();
        let counts = &owner.program.counts;
        counts.site_lends.fetch_add(1, Relaxed);
        if index != 0 {
            counts.site_returns.fetch_add(1, Relaxed);
            let selected = self.0.remove(index).unwrap();
            self.0.push_front(selected);
        }
        if let (Some(a), Some(b)) = (&owner.program.graphics, graphics)
            && !Arc::ptr_eq(a, b)
        {
            counts.site_interface_lends.fetch_add(1, Relaxed);
        }
        Some(owner)
    }

    /// Release the displaced optional owner after the caller's procedure lock.
    pub fn install(
        &mut self,
        program: Arc<StageTemplate>,
    ) -> (Arc<StageProcedure>, Option<Arc<StageProcedure>>) {
        // Capture is ordered, but a completed concurrent nomination may already
        // have installed this exact declaration while its source was resolved.
        if let Some(owner) = self.lend(&program.source, program.graphics.as_ref()) {
            return (owner, None);
        }
        program.counts.site_builds.fetch_add(1, Relaxed);
        let owner = Arc::new(StageProcedure {
            program,
            site: StageSite::default(),
        });
        let retired = (self.0.len() == Self::VARIANTS).then(|| self.0.pop_back().unwrap());
        if retired.is_some() {
            owner.program.counts.site_evictions.fetch_add(1, Relaxed);
        }
        self.0.push_front(owner.clone());
        (owner, retired)
    }
}
