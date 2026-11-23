//! Retired whole-programme slots separate native structure from current input authority.
mod command;
mod compares;
mod data;
mod draws;
mod exact;
mod facts;
mod identity;
mod idle;
mod outputs;
mod plan;
mod record;
use super::{
    outputs::COHORT_WORK,
    stream::{Recorded, Stream},
    timestamps::Batches,
};
use crate::{
    Error,
    context::Context,
    generated::{TapeActions, changes, storage::Storage},
    retirement::pressure::{Pressure, Ticket},
    timestamp::Engine,
};
use ash::vk;
pub(crate) use command::Recycler as CommandRecycler;
use data::Table;
use idle::Idle;
use plan::Input;
use std::sync::{Arc, Mutex, Weak};

const ROOT_WORK: std::ops::Range<usize> = 50..56;
pub(super) const WORK: usize = ROOT_WORK.end;

struct Template {
    // Both primaries die before any resource whose physical address they embed.
    command: command::Command,
    // True only after this original tape completed with these exact records.
    preprocessed: bool,
    physically_retired: bool,
    identity: Arc<identity::Identity>,
    registry: Weak<Cache>,
    facts: facts::Facts,
    exact: Option<exact::Invocation>,
    timestamps: Batches,
    actions: TapeActions,
    tables: Vec<Table>,
    _predicate: Storage,
    _engine: Arc<Engine>,
    _compare_engine: Option<Arc<crate::predicate::Engine>>,
    hash: u64,
    bytes: u64,
    last_use: u64,
    // Only a second genuine physical use earns protection, not a lookup.
    protected: bool,
}

/// This owner belongs to Device, not Context. Private physical query and pipeline
/// owners can survive idle retention without creating a Context cache cycle.
pub(crate) struct Cache {
    idle: Mutex<Idle>,
    reclaim: Arc<Pressure>,
}

pub(super) struct Lease {
    template: Option<Template>,
    cache: Arc<Cache>,
    reused: bool,
    pub(super) changes: Option<Box<changes::Changes>>,
}

pub(super) struct Product {
    pub lease: Lease,
    pub command: vk::CommandBuffer,
    pub preprocess: Option<vk::CommandBuffer>,
    pub timestamps: Batches,
    pub recorded: Recorded,
}

impl Cache {
    pub(crate) fn new(reclaim: Arc<Pressure>) -> Self {
        Self {
            idle: Default::default(),
            reclaim,
        }
    }

    pub(crate) fn refresh(&self, ctx: &Context) -> Result<(), Error> {
        let mut idle = self
            .idle
            .lock()
            .map_err(|_| Error::Invalid("retained tape cache poisoned"))?;
        if self.reclaim.ticket()?.is_some() {
            return Ok(());
        }
        let sample = ctx.renderer.device_memory_budget();
        let before = idle.bytes;
        let discarded = idle.refresh(sample);
        self.must_reclaim(idle, discarded, before, "budget")?;
        Ok(())
    }

    pub(crate) fn reclaim_for_allocation(&self) -> Result<Option<Ticket>, Error> {
        let mut idle = self
            .idle
            .lock()
            .map_err(|_| Error::Invalid("retained tape cache poisoned"))?;
        if let Some(ticket) = self.reclaim.ticket()? {
            return Ok(Some(ticket));
        }
        if idle.bytes == 0 {
            return Ok(None);
        }
        let before = idle.bytes;
        let discarded = idle.evict_for_allocation();
        self.must_reclaim(idle, discarded, before, "allocation")
    }

    pub(crate) fn wait_reclaim_step(&self, ticket: &mut Ticket) -> Result<bool, Error> {
        self.reclaim.wait_step(ticket)
    }

    fn must_reclaim(
        &self,
        mut idle: std::sync::MutexGuard<'_, Idle>,
        discarded: Vec<Template>,
        before: u64,
        reason: &'static str,
    ) -> Result<Option<Ticket>, Error> {
        if discarded.is_empty() {
            return Ok(None);
        }
        let bytes = before - idle.bytes;
        let count = discarded.len();
        match self.reclaim.enqueue(discarded, bytes) {
            Ok(charge) => {
                idle.must_reclaim = Some(charge);
                platform::frame_trace::event(
                    "nvn_tape_reclaim_admitted",
                    format_args!("reason={reason} owners={count} estimated_bytes={bytes}"),
                );
                self.reclaim.ticket()
            }
            Err((error, discarded)) => {
                // Failure is terminal for this capacity handoff. Drop only
                // after the index lock; destructors remove their old links.
                drop(idle);
                drop(discarded);
                Err(error)
            }
        }
    }

    pub(super) fn prepare<'a>(
        self: &Arc<Self>,
        ctx: &Arc<Context>,
        streams: impl Iterator<Item = Stream<'a>> + Clone,
        clock: Option<&Arc<Engine>>,
        work: &mut [u64; WORK],
    ) -> Result<Option<Product>, Error> {
        let Some(engine) = clock else {
            work[13] = 1;
            return Ok(None);
        };
        let exact_key = exact::key(streams.clone());
        if let Some(key) = exact_key.as_deref()
            && let Some(template) = self.exact(key, engine, work)?
        {
            let invocation = template.exact.as_ref().unwrap();
            let counts = invocation.counts;
            let seeds = invocation.seeds();
            work[43] = 1;
            return Ok(Some(
                self.product(template, counts, seeds, true, work, None),
            ));
        }
        let input = match Input::new(ctx, streams.clone())? {
            Ok(Some(input)) => input,
            Ok(None) => {
                work[12] = 1;
                return Ok(None);
            }
            Err(reason) => {
                work[6 + reason as usize] = 1;
                return Ok(None);
            }
        };
        let counts = exact::Counts::from(&input);
        let mut discarded = Vec::new();
        let (prior, last_use) = {
            let mut idle = self
                .idle
                .lock()
                .map_err(|_| Error::Invalid("retained tape cache poisoned"))?;
            idle.clock = idle.clock.saturating_add(1);
            let last_use = idle.clock;
            let selected = idle.rows.get_mut(&input.hash).and_then(|rows| {
                for index in (0..rows.len()).rev() {
                    if !rows[index].identity.live() {
                        discarded.push(rows.swap_remove(index));
                    }
                }
                rows.iter()
                    .position(|row| {
                        Arc::ptr_eq(&row._engine, engine) && row.identity.matches(&input)
                    })
                    .map(|index| rows.swap_remove(index))
            });
            for template in discarded.iter().chain(selected.iter()) {
                idle.remove(template);
            }
            for template in &discarded {
                idle.note_expired(template.identity.expired());
            }
            if selected.is_none() && platform::frame_trace::event_enabled("nvn_ordered_batch") {
                let reason = idle
                    .active
                    .get(&input.hash)
                    .into_iter()
                    .flatten()
                    .filter_map(Weak::upgrade)
                    .filter(|identity| identity.live())
                    .map(|identity| identity.difference(&input).unwrap_or(25))
                    .max()
                    .unwrap_or(19);
                work[reason] += 1;
            }
            if idle.rows.get(&input.hash).is_some_and(Vec::is_empty) {
                idle.rows.remove(&input.hash);
            }
            idle.report(work);
            (selected, last_use)
        };
        // Expired fixed operands cannot be revived; release native owners unlocked.
        drop(discarded);
        let reused = prior.is_some();
        let mut template = match prior {
            Some(template) => template,
            None => {
                let timestamps = Batches::new(streams.map(|stream| stream.source), Some(engine))?;
                let Some(draws) = draws::Draws::new(ctx, &input)? else {
                    work[14] = 1;
                    return Ok(None);
                };
                work[46..50].copy_from_slice(&draws.actions.recording_work());
                work[ROOT_WORK].copy_from_slice(&draws.root_work);
                work[4..6].copy_from_slice(&draws.publication);
                let mut template = record::record(ctx, &input, timestamps, engine.clone(), draws)?;
                template.registry = Arc::downgrade(self);
                let mut idle = self
                    .idle
                    .lock()
                    .map_err(|_| Error::Invalid("retained tape cache poisoned"))?;
                idle.active
                    .entry(input.hash)
                    .or_default()
                    .push(Arc::downgrade(&template.identity));
                idle.live += 1;
                idle.largest = idle.largest.max(template.total_bytes());
                template
            }
        };
        template.last_use = last_use;
        let mut changes = (reused
            && template.physically_retired
            && platform::frame_trace::event_enabled(changes::EVENT))
        .then(Box::<changes::Changes>::default);
        if reused {
            let (counts, explicit_changed) = template.actions.publish(
                |i, row| input.pack(i, row),
                |i| input.launch(i).immutable_stage_roots(),
                |i| input.launch(i).ordinal_operands(),
                changes.as_deref_mut(),
                (&mut work[ROOT_WORK]).try_into().unwrap(),
            )?;
            template.preprocessed &= !explicit_changed;
            work[4..6].copy_from_slice(&counts);
            template.facts.reports[COHORT_WORK].fill(0);
            for table in &mut template.tables {
                let counts = table.update(&input.entries)?;
                work[4] += counts[0];
                work[5] += counts[1];
                for (sum, value) in template.facts.reports[COHORT_WORK]
                    .iter_mut()
                    .zip(table.cohort_work())
                {
                    *sum += value;
                }
            }
            work[17] = work[4];
            work[18] = work[5];
        } else {
            let table_bytes = template.tables.iter().map(Table::input_bytes).sum::<u64>();
            work[4] += table_bytes;
            work[5] += table_bytes;
            work[15] = work[4];
            work[16] = work[5];
        }
        let seeds = input.seed_images.lend();
        template.exact = exact_key.map(|key| exact::Invocation::new(key, counts, &seeds));
        Ok(Some(
            self.product(template, counts, seeds, reused, work, changes),
        ))
    }

    fn exact(
        &self,
        key: &[u64],
        engine: &Arc<Engine>,
        work: &mut [u64; WORK],
    ) -> Result<Option<Template>, Error> {
        let mut idle = self
            .idle
            .lock()
            .map_err(|_| Error::Invalid("retained tape cache poisoned"))?;
        let found = idle.take_exact(key, engine);
        let Some(mut template) = found else {
            return Ok(None);
        };
        // The complete sequence of live Sources owns every matched operand.
        // Their original mapping/material/alias admission still ran before
        // linking. The exact key adds no independent authority.
        idle.clock = idle.clock.saturating_add(1);
        template.last_use = idle.clock;
        idle.report(work);
        Ok(Some(template))
    }

    fn product(
        self: &Arc<Self>,
        mut template: Template,
        counts: exact::Counts,
        seeds: Vec<crate::Surface>,
        reused: bool,
        work: &mut [u64; WORK],
        changes: Option<Box<changes::Changes>>,
    ) -> Product {
        work[usize::from(reused)] = 1;
        work[2] = counts.draws;
        work[3] = counts.entries;
        work[44] = counts.dispatches;
        work[45] = counts.replicas;
        let preprocess = template
            .command
            .preprocess()
            .filter(|_| !template.preprocessed);
        work[40] = u64::from(preprocess.is_some());
        work[41] = if preprocess.is_some() {
            template.actions.explicit_draws()
        } else {
            0
        };
        work[42] = if preprocess.is_none() {
            template.actions.explicit_draws()
        } else {
            0
        };
        let recorded = template.facts.recorded(counts, seeds, reused);
        let reuse_of_retired = reused && template.physically_retired;
        template.physically_retired = false;
        Product {
            command: template.command.buffer(),
            preprocess,
            timestamps: template.timestamps.clone(),
            recorded,
            lease: Lease {
                template: Some(template),
                cache: self.clone(),
                reused: reuse_of_retired,
                changes,
            },
        }
    }
}

impl Lease {
    pub(super) fn mark_physical_retirement(&mut self) {
        if let Some(template) = self.template.as_mut() {
            template.physically_retired = true;
            template.preprocessed = true;
            template.protected |= self.reused;
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let Some(template) = self.template.take() else {
            return;
        };
        // Rejected or evicted products can release driver command pools. Drop
        // them only after giving back the tape directory.
        let discarded = self
            .cache
            .idle
            .lock()
            .ok()
            .map(|mut idle| idle.give(template));
        drop(discarded);
    }
}

impl Template {
    fn total_bytes(&self) -> u64 {
        self.private_bytes()
            + self
                .identity
                .charges
                .iter()
                .map(|(_, bytes)| *bytes)
                .sum::<u64>()
    }

    fn private_bytes(&self) -> u64 {
        self.bytes + self.exact.as_ref().map_or(0, exact::Invocation::bytes)
    }
}

impl Drop for Template {
    fn drop(&mut self) {
        if let Some(cache) = self.registry.upgrade()
            && let Ok(mut idle) = cache.idle.lock()
        {
            if let Some(rows) = idle.active.get_mut(&self.hash) {
                rows.retain(|row| row.as_ptr() != Arc::as_ptr(&self.identity));
                if rows.is_empty() {
                    idle.active.remove(&self.hash);
                }
                idle.live -= 1;
            }
        }
    }
}
