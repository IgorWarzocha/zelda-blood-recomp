//! Query resolution is an ordered issue dependency, not an end-of-draw action.
//! Preparation changes only touched counters; failed queue calls keep the ledger.
use super::*;
use crate::Program;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(crate) struct Ledger {
    pending: HashMap<usize, Pending>,
}

#[derive(Clone)]
struct Pending {
    queries: Vec<Query>,
    ids: HashSet<usize>,
}

pub(crate) struct Prepared {
    pub(crate) programs: Vec<Program>,
    updates: HashMap<usize, Option<Pending>>,
}

impl Ledger {
    pub(crate) fn prepare_with<'a>(
        &self,
        preparation: &crate::Preparation,
        maps: &crate::map::Maps,
        programs: impl Iterator<Item = &'a Program>,
        mut position: impl FnMut(usize, usize),
    ) -> Result<Prepared, Error> {
        let mut plan = Prepared {
            programs: Vec::with_capacity(programs.size_hint().0),
            updates: Default::default(),
        };
        let mut input = 0;
        for program in programs {
            position(input, plan.programs.len());
            input += 1;
            let effects = &program.0.encoding()?.samples;
            for (counter, boundary) in &effects.leading {
                if matches!(boundary, Boundary::Report) {
                    plan.resolve(self, preparation, maps, counter.identity())?;
                } else {
                    plan.updates.insert(counter.identity(), None);
                }
            }
            // Preserve a retained program's previous execution before its
            // query resets run again. Maintenance bounds unobserved history
            // to BATCH_QUERIES plus the final program's own segments.
            for slot in &effects.slots {
                let id = slot.owner().identity();
                let pending = plan
                    .updates
                    .get(&id)
                    .map_or_else(|| self.pending.get(&id), Option::as_ref);
                if pending.is_some_and(|p| {
                    p.ids.contains(&slot.identity()) || p.queries.len() >= BATCH_QUERIES
                }) {
                    plan.resolve(self, preparation, maps, id)?;
                }
            }
            plan.programs.push(program.clone());
            for query in &effects.trailing {
                let pending = plan
                    .counter(self, query.owner().identity())
                    .get_or_insert_with(|| Pending {
                        queries: Vec::new(),
                        ids: HashSet::new(),
                    });
                if !pending.ids.insert(query.identity()) {
                    return Err(Error::Invalid(
                        "unresolved sample query would be overwritten",
                    ));
                }
                pending.queries.push(query.clone());
            }
        }
        position(input, plan.programs.len());
        Ok(plan)
    }

    pub(crate) fn accept(&mut self, plan: Prepared) -> Vec<Program> {
        for (id, pending) in plan.updates {
            if let Some(pending) = pending {
                self.pending.insert(id, pending);
            } else {
                self.pending.remove(&id);
            }
        }
        plan.programs
    }
}

impl Prepared {
    fn counter(&mut self, ledger: &Ledger, id: usize) -> &mut Option<Pending> {
        self.updates
            .entry(id)
            .or_insert_with(|| ledger.pending.get(&id).cloned())
    }

    fn resolve(
        &mut self,
        ledger: &Ledger,
        preparation: &crate::Preparation,
        maps: &crate::map::Maps,
        id: usize,
    ) -> Result<(), Error> {
        let Some(pending) = self.counter(ledger, id).take() else {
            return Ok(());
        };
        let mut owned = preparation.begin_recording();
        preparation.record_mapped(&mut owned, Some(maps), |r| {
            r.ops.push(Op::SampleReduce(pending.queries));
            Ok(())
        })?;
        self.programs.push(preparation.finish(owned)?);
        Ok(())
    }
}
