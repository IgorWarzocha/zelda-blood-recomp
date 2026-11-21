//! Keep query lifetime and semantic counter observations with the encoding.
use super::*;
use std::collections::{BTreeMap, HashMap};

#[derive(Default)]
pub(crate) struct Effects {
    // The first observation determines whether earlier programs contribute.
    pub(super) leading: Vec<(Samples, Boundary)>,
    pub(crate) slots: Vec<Query>,
    pub(super) trailing: Vec<Query>,
    reductions: Vec<Arc<Reduction>>,
}

impl Effects {
    pub(crate) fn resolved_work(&self) -> (usize, usize) {
        self.reductions
            .iter()
            .fold((0, 0), |(queries, batches), reduction| {
                (
                    queries + reduction.query_count(),
                    batches + reduction.batch_count(),
                )
            })
    }
}

pub(crate) struct Recording<'a> {
    active: Option<Query>,
    pending: BTreeMap<usize, (Samples, Vec<Query>)>,
    boundaries: HashMap<usize, Boundary>,
    borrowed: Option<std::slice::Iter<'a, Query>>,
    effects: Effects,
}

impl<'a> Recording<'a> {
    pub(crate) fn new(borrowed: Option<&'a [Query]>) -> Self {
        Self {
            active: None,
            pending: Default::default(),
            boundaries: Default::default(),
            borrowed: borrowed.map(|slots| slots.iter()),
            effects: Default::default(),
        }
    }

    fn close(&mut self, cmd: vk::CommandBuffer) {
        if let Some(query) = self.active.take() {
            query.end(cmd);
            self.pending
                .entry(query.owner().identity())
                .or_insert_with(|| (query.owner().clone(), Vec::new()))
                .1
                .push(query);
        }
    }

    pub(crate) fn needs_outside_rendering(&self, op: &Op) -> bool {
        match op {
            Op::Launch(launch) => match &launch.samples {
                Some(owner) => self
                    .active
                    .as_ref()
                    .is_none_or(|query| !query.owner().same(owner)),
                None => launch.draw().is_some() && self.active.is_some(),
            },
            Op::SampleBoundary(..) => true,
            Op::Scene(_) => self.active.is_some(),
            _ => false,
        }
    }

    pub(crate) fn before(&mut self, cmd: vk::CommandBuffer, op: &Op) -> Result<(), Error> {
        match op {
            Op::Launch(launch) => {
                if let Some(owner) = &launch.samples {
                    if self.active.as_ref().is_some_and(|q| q.owner().same(owner)) {
                        return Ok(());
                    }
                    self.close(cmd);
                    let query = match &mut self.borrowed {
                        Some(slots) => slots
                            .next()
                            .filter(|q| q.owner().same(owner))
                            .cloned()
                            .ok_or(Error::Invalid("diagnostic sample query mismatch"))?,
                        None => Query::new(owner)?,
                    };
                    query.begin(cmd);
                    self.effects.slots.push(query.clone());
                    self.active = Some(query);
                } else if launch.draw().is_some() {
                    self.close(cmd);
                }
            }
            Op::SampleBoundary(owner, boundary) => {
                self.close(cmd);
                if self
                    .boundaries
                    .insert(owner.identity(), *boundary)
                    .is_none()
                {
                    self.effects.leading.push((owner.clone(), *boundary));
                }
                if let Some((owner, queries)) = self.pending.remove(&owner.identity())
                    && matches!(boundary, Boundary::Report)
                {
                    let reduction = Reduction::new(owner, queries)?;
                    reduction.record(cmd);
                    self.effects.reductions.push(reduction);
                }
            }
            // Host-generated scene draws do not contribute to the guest count.
            Op::Scene(_) => self.close(cmd),
            _ => {}
        }
        Ok(())
    }

    pub(crate) fn finish(mut self, cmd: vk::CommandBuffer) -> Result<Effects, Error> {
        self.close(cmd);
        if self
            .borrowed
            .as_mut()
            .is_some_and(|slots| slots.next().is_some())
        {
            return Err(Error::Invalid("unused diagnostic sample queries"));
        }
        self.effects
            .trailing
            .extend(self.pending.into_values().flat_map(|(_, q)| q));
        Ok(self.effects)
    }
}
