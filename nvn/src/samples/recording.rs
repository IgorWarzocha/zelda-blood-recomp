//! A query brackets a guest draw or a compatible draw region. Resets
//! precede rendering; reductions are semantic report outputs, not draw cuts.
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

pub(crate) struct Recording {
    active: Option<Query>,
    next: usize,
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
            owners
                .iter()
                .map(Query::new)
                .collect::<Result<Vec<_>, _>>()?
        };
        Ok(Self {
            active: None,
            next: 0,
            pending: Default::default(),
            boundaries: Default::default(),
            effects: Effects {
                slots,
                ..Default::default()
            },
        })
    }

    pub(crate) fn reset(&self, cmd: vk::CommandBuffer) {
        for query in &self.effects.slots {
            query.reset(cmd);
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

    /// No report or reset can occur inside a generated region. One precise
    /// query therefore gives the original owner's sum over all its draws.
    /// Keep every original lease alive for diagnostic replacement, but never
    /// put an unissued extra slot into a result reduction.
    pub(crate) fn begin_region(
        &mut self,
        cmd: vk::CommandBuffer,
        owner: Option<&Samples>,
        draws: usize,
    ) -> Result<(), Error> {
        if draws == 0 {
            return Err(Error::Invalid("empty sample region"));
        }
        if let Some(owner) = owner {
            let end = self
                .next
                .checked_add(draws)
                .ok_or(Error::Invalid("sample region length"))?;
            if !self
                .effects
                .slots
                .get(self.next..end)
                .is_some_and(|slots| slots.iter().all(|query| query.owner().same(owner)))
            {
                return Err(Error::Invalid("sample region owner order"));
            }
            self.begin_draw(cmd, Some(owner))?;
            self.next = end;
            Ok(())
        } else {
            self.begin_draw(cmd, None)
        }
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
        if self.active.is_some() || self.next != self.effects.slots.len() {
            return Err(Error::Invalid("unfinished guest sample query sequence"));
        }
        self.effects
            .trailing
            .extend(self.pending.into_values().flat_map(|(_, q)| q));
        Ok(self.effects)
    }
}
