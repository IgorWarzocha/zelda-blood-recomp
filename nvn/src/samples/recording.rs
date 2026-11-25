//! A query brackets a guest draw or a compatible draw region. Resets
//! precede rendering; reductions are semantic report outputs, not draw cuts.
use super::*;
use ash::vk::Handle;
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

pub(crate) struct Recording {
    active: Option<Query>,
    next: usize,
    ordinary_slots: usize,
    pending: BTreeMap<usize, (Samples, Vec<Query>)>,
    boundaries: HashMap<usize, Boundary>,
    effects: Effects,
}

impl Recording {
    pub(crate) fn new(owners: &[Samples], borrowed: Option<&[Query]>) -> Result<Self, Error> {
        let slots = if let Some(slots) = borrowed {
            if slots.len() != owners.len()
                || slots
                    .iter()
                    .zip(owners)
                    .any(|(q, owner)| !q.owner().same(owner))
            {
                return Err(Error::Invalid("diagnostic sample query mismatch"));
            }
            slots.to_vec()
        } else {
            let mut slots = Vec::with_capacity(owners.len());
            for run in owners.chunk_by(Samples::same) {
                Query::append(&run[0], run.len(), &mut slots)?;
            }
            slots
        };
        Ok(Self {
            active: None,
            next: 0,
            ordinary_slots: slots.len(),
            pending: Default::default(),
            boundaries: Default::default(),
            effects: Effects {
                slots,
                ..Default::default()
            },
        })
    }

    pub(crate) fn reset(&self, cmd: vk::CommandBuffer) {
        // All slots reset before their first begin. Sorting here changes
        // only native reset commands, never the issue/draw ledger order.
        let mut slots = self
            .effects
            .slots
            .iter()
            .map(|q| (q.location(), q))
            .collect::<Vec<_>>();
        slots.sort_unstable_by_key(|&((pool, slot), _)| (pool.as_raw(), slot));
        let mut at = 0;
        while let Some(&((pool, first), q)) = slots.get(at) {
            let mut count = 1;
            while slots
                .get(at + count as usize)
                .is_some_and(|&(location, _)| location == (pool, first + count))
            {
                count += 1;
            }
            q.reset_run(cmd, count);
            at += count as usize;
        }
    }

    // Called only after vkCmdBeginRendering and before the actual guest draw.
    pub(crate) fn begin_draw(
        &mut self,
        cmd: vk::CommandBuffer,
        owner: Option<&Samples>,
    ) -> Result<(), Error> {
        if self.active.is_some() {
            return Err(Error::Invalid("nested guest occlusion query"));
        }
        let Some(owner) = owner else {
            return Ok(());
        };
        let query = self
            .effects
            .slots
            .get(self.next)
            .filter(|q| q.owner().same(owner))
            .ok_or(Error::Invalid("guest sample query order"))?
            .clone();
        self.next += 1;
        query.begin(cmd);
        self.active = Some(query);
        Ok(())
    }

    /// The retained primary issued this exact aggregate query at the current
    /// logical position. Register its current semantic lease with the same
    /// report/reset ledger as an ordinary draw, without resetting it here.
    pub(crate) fn adopt_region(&mut self, query: Query) -> Result<(), Error> {
        if self.active.is_some() {
            return Err(Error::Invalid("generated query inside guest draw"));
        }
        self.effects.slots.push(query.clone());
        self.pending
            .entry(query.owner().identity())
            .or_insert_with(|| (query.owner().clone(), Vec::new()))
            .1
            .push(query);
        Ok(())
    }

    pub(crate) fn end_draw(&mut self, cmd: vk::CommandBuffer) {
        if let Some(query) = self.active.take() {
            query.end(cmd);
            self.pending
                .entry(query.owner().identity())
                .or_insert_with(|| (query.owner().clone(), Vec::new()))
                .1
                .push(query);
        }
    }

    pub(crate) fn observe(
        &mut self,
        owner: &Samples,
        boundary: Boundary,
    ) -> Result<Option<Arc<Reduction>>, Error> {
        if self.active.is_some() {
            return Err(Error::Invalid("sample observation inside guest draw"));
        }
        if self.boundaries.insert(owner.identity(), boundary).is_none() {
            self.effects.leading.push((owner.clone(), boundary));
        }
        let reduction = match self.pending.remove(&owner.identity()) {
            Some((owner, queries)) if matches!(boundary, Boundary::Report) => {
                Some(Reduction::new(owner, queries)?)
            }
            _ => None,
        };
        if let Some(reduction) = &reduction {
            self.effects.reductions.push(reduction.clone());
        }
        Ok(reduction)
    }

    pub(crate) fn finish(mut self) -> Result<Effects, Error> {
        if self.active.is_some() || self.next != self.ordinary_slots {
            return Err(Error::Invalid("unfinished guest sample query sequence"));
        }
        self.effects
            .trailing
            .extend(self.pending.into_values().flat_map(|(_, q)| q));
        Ok(self.effects)
    }
}
