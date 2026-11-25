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
    resolved: (usize, usize),
}

impl Effects {
    pub(crate) fn resolved_work(&self) -> (usize, usize) {
        self.resolved
    }
}

pub(crate) struct Recording {
    active: Option<Query>,
    next: usize,
    ordinary_slots: usize,
    pending: BTreeMap<usize, Vec<Query>>,
    boundaries: HashMap<usize, Boundary>,
    effects: Effects,
}

impl Recording {
    pub(crate) fn new<'a>(
        mut owners: impl Iterator<Item = &'a Samples>,
        borrowed: Option<&[Query]>,
    ) -> Result<Self, Error> {
        let slots = if let Some(slots) = borrowed {
            if slots
                .iter()
                .any(|q| owners.next().is_none_or(|owner| !q.owner().same(owner)))
                || owners.next().is_some()
            {
                return Err(Error::Invalid("diagnostic sample query mismatch"));
            }
            slots.to_vec()
        } else {
            let mut slots = Vec::new();
            let mut owners = owners.peekable();
            while let Some(owner) = owners.next() {
                let mut count = 1;
                while owners.next_if(|next| owner.same(next)).is_some() {
                    count += 1;
                }
                slots.reserve(count);
                Query::append(owner, count, &mut slots)?;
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

    /// A retained draw span issued these original queries at this position.
    /// Its primary owns their resets; outer reports consume the same leases.
    pub(crate) fn adopt(&mut self, effects: &Effects) -> Result<(), Error> {
        if self.active.is_some() || !effects.leading.is_empty() {
            return Err(Error::Invalid("sample effects are not a draw span"));
        }
        self.effects.slots.extend(effects.slots.iter().cloned());
        for query in &effects.trailing {
            self.pending
                .entry(query.owner().identity())
                .or_default()
                .push(query.clone());
        }
        Ok(())
    }

    pub(crate) fn end_draw(&mut self, cmd: vk::CommandBuffer) {
        if let Some(query) = self.active.take() {
            query.end(cmd);
            self.pending
                .entry(query.owner().identity())
                .or_default()
                .push(query);
        }
    }

    pub(crate) fn observe(
        &mut self,
        owner: &Samples,
        boundary: Boundary,
    ) -> Result<Vec<Query>, Error> {
        if self.active.is_some() {
            return Err(Error::Invalid("sample observation inside guest draw"));
        }
        if self.boundaries.insert(owner.identity(), boundary).is_none() {
            self.effects.leading.push((owner.clone(), boundary));
        }
        let queries = match self.pending.remove(&owner.identity()) {
            Some(queries) if matches!(boundary, Boundary::Report) => queries,
            _ => Vec::new(),
        };
        self.effects.resolved.0 += queries.len();
        self.effects.resolved.1 += queries.len().div_ceil(BATCH_QUERIES);
        Ok(queries)
    }

    pub(crate) fn finish(mut self) -> Result<Effects, Error> {
        if self.active.is_some() || self.next != self.ordinary_slots {
            return Err(Error::Invalid("unfinished guest sample query sequence"));
        }
        self.effects
            .trailing
            .extend(self.pending.into_values().flatten());
        Ok(self.effects)
    }
}
