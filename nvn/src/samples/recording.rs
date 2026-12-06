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

    pub(crate) fn has_no_trailing(&self) -> bool {
        self.trailing.is_empty()
    }

    /// Host-reset every slot owned by a physically retired retained tape that
    /// was already consumed inside that tape (i.e. not trailing in `Ledger`).
    pub(crate) fn host_reset_consumed(&self) {
        if !self.slots.first().is_some_and(Query::host_reset_supported) {
            return;
        }
        let mut slots: Vec<((vk::QueryPool, u32), &Query)> = if self.trailing.is_empty() {
            self.slots.iter().map(|q| (q.location(), q)).collect()
        } else {
            let trailing_ids: std::collections::HashSet<usize> =
                self.trailing.iter().map(Query::identity).collect();
            self.slots
                .iter()
                .filter(|q| !trailing_ids.contains(&q.identity()))
                .map(|q| (q.location(), q))
                .collect()
        };
        if slots.is_empty() {
            return;
        }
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
            q.host_reset_run(count);
            at += count as usize;
        }
    }
}

pub(crate) struct Recording {
    active: Option<Query>,
    active_precise: bool,
    lazy: bool,
    next: usize,
    ordinary_slots: usize,
    preallocated: HashMap<usize, Vec<Query>>,
    pending: BTreeMap<usize, Vec<Query>>,
    boundaries: HashMap<usize, Boundary>,
    effects: Effects,
}

impl Recording {
    /// On devices with Vulkan 1.2 `hostQueryReset`, pre-allocate one contiguous
    /// query run per `Samples` owner in a single lock acquisition so parallel
    /// `nvn-record-*` workers never interleave indices and `vkCmdCopyQueryPoolResults`
    /// collapses into one contiguous `WAIT` copy per flush.
    pub(crate) fn preallocated<'a>(
        owners: impl Iterator<Item = &'a Samples>,
    ) -> Result<Self, Error> {
        let mut counts: HashMap<usize, (&'a Samples, usize)> = HashMap::new();
        for owner in owners {
            counts
                .entry(owner.identity())
                .and_modify(|(_, count)| *count += 1)
                .or_insert((owner, 1));
        }
        let mut preallocated = HashMap::with_capacity(counts.len());
        for (id, (owner, count)) in counts {
            let mut run = Vec::with_capacity(count);
            Query::append(owner, count, &mut run)?;
            // Reverse so `pop()` hands out ascending contiguous indices (k, k+1, ...).
            run.reverse();
            preallocated.insert(id, run);
        }
        Ok(Self {
            active: None,
            active_precise: true,
            lazy: true,
            next: 0,
            ordinary_slots: 0,
            preallocated,
            pending: Default::default(),
            boundaries: Default::default(),
            effects: Effects::default(),
        })
    }

    /// Fallback lazy allocator when exact owner counts aren't pre-counted.
    #[allow(dead_code)]
    pub(crate) fn lazy() -> Self {
        Self {
            active: None,
            active_precise: true,
            lazy: true,
            next: 0,
            ordinary_slots: 0,
            preallocated: Default::default(),
            pending: Default::default(),
            boundaries: Default::default(),
            effects: Effects::default(),
        }
    }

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
            active_precise: true,
            lazy: false,
            next: 0,
            ordinary_slots: slots.len(),
            preallocated: Default::default(),
            pending: Default::default(),
            boundaries: Default::default(),
            effects: Effects {
                slots,
                ..Default::default()
            },
        })
    }

    pub(crate) fn reset(&self, cmd: vk::CommandBuffer) {
        if self.lazy
            || self
                .effects
                .slots
                .first()
                .is_some_and(Query::host_reset_supported)
        {
            return;
        }
        Self::reset_slots(cmd, self.effects.slots.iter());
    }

    /// Retained tapes reuse their query slots across replays. When host reset
    /// is enabled, consumed slots reset on host at physical retirement; only
    /// slots whose counter has trailing unread results still reset on GPU
    /// (after `Ledger` inserts `Op::SampleReduce` ahead of the replay).
    pub(crate) fn reset_for_tape(
        &self,
        cmd: vk::CommandBuffer,
        trailing_owners: &std::collections::HashSet<usize>,
    ) {
        if self
            .effects
            .slots
            .first()
            .is_some_and(Query::host_reset_supported)
        {
            if trailing_owners.is_empty() {
                return;
            }
            Self::reset_slots(
                cmd,
                self.effects
                    .slots
                    .iter()
                    .filter(|q| trailing_owners.contains(&q.owner().identity())),
            );
            return;
        }
        Self::reset_slots(cmd, self.effects.slots.iter());
    }

    fn reset_slots<'a>(cmd: vk::CommandBuffer, iter: impl Iterator<Item = &'a Query>) {
        // All slots reset before their first begin. Sorting here changes
        // only native reset commands, never the issue/draw ledger order.
        let mut slots = iter.map(|q| (q.location(), q)).collect::<Vec<_>>();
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

    /// Coalesce adjacent compatible draws inside one rendering instance into
    /// one occlusion query (avoiding per-draw `DB_COUNT_CONTROL` context rolls).
    /// Must only be called inside an active rendering instance.
    pub(crate) fn ensure_draw(
        &mut self,
        cmd: vk::CommandBuffer,
        owner: Option<&Samples>,
        precise: bool,
        continue_rendering: bool,
    ) -> Result<(), Error> {
        if let Some(active) = &self.active {
            if continue_rendering
                && owner.is_some_and(|o| active.owner().same(o))
                && (!precise || self.active_precise)
            {
                return Ok(());
            }
            self.end_draw(cmd);
        }
        let Some(owner) = owner else {
            return Ok(());
        };
        self.start_query(cmd, owner, precise)
    }

    // Called only after vkCmdBeginRendering and before the actual guest draw.
    pub(crate) fn begin_draw(
        &mut self,
        cmd: vk::CommandBuffer,
        owner: Option<&Samples>,
        precise: bool,
    ) -> Result<(), Error> {
        if self.active.is_some() {
            return Err(Error::Invalid("nested guest occlusion query"));
        }
        let Some(owner) = owner else {
            return Ok(());
        };
        self.start_query(cmd, owner, precise)
    }

    fn start_query(
        &mut self,
        cmd: vk::CommandBuffer,
        owner: &Samples,
        precise: bool,
    ) -> Result<(), Error> {
        let query = if self.lazy {
            let q = match self
                .preallocated
                .get_mut(&owner.identity())
                .and_then(Vec::pop)
            {
                Some(q) => q,
                None => Query::take_one(owner)?,
            };
            self.effects.slots.push(q.clone());
            self.ordinary_slots += 1;
            self.next += 1;
            q
        } else {
            let q = self
                .effects
                .slots
                .get(self.next)
                .filter(|q| q.owner().same(owner))
                .ok_or(Error::Invalid("guest sample query order"))?
                .clone();
            self.next += 1;
            q
        };
        query.begin(cmd, precise);
        self.active = Some(query);
        self.active_precise = precise;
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

    pub(crate) fn has_no_pending(&self) -> bool {
        self.active.is_none() && self.pending.is_empty()
    }

    pub(crate) fn finish(mut self) -> Result<Effects, Error> {
        if self.active.is_some() || (!self.lazy && self.next != self.ordinary_slots) {
            return Err(Error::Invalid("unfinished guest sample query sequence"));
        }
        self.effects
            .trailing
            .extend(self.pending.into_values().flatten());
        Ok(self.effects)
    }
}
