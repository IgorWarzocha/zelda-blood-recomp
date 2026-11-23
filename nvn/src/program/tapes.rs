//! Retired whole-programme slots separate native structure from current input authority.
mod command;
mod compares;
mod data;
mod draws;
mod exact;
mod facts;
mod identity;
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
    timestamp::Engine,
};
use ash::vk::{self, Handle};
pub(crate) use command::Recycler as CommandRecycler;
use data::Table;
use plan::Input;
use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex, Weak},
};

const IDLE_BYTES: u64 = 256 * 1024 * 1024;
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
    hash: u64,
    bytes: u64,
    last_use: u64,
}

#[derive(Default)]
struct Idle {
    rows: HashMap<u64, Vec<Template>>,
    recency: BTreeSet<(u64, u64, u64)>,
    exact: HashMap<exact::Key, (u64, u64, u64)>,
    clock: u64,
    bytes: u64,
    shared: HashMap<usize, (usize, u64)>,
    fixed_bytes: u64,
    active: HashMap<u64, Vec<Weak<identity::Identity>>>,
    live: u64,
    returned: u64,
    evicted: u64,
    unretained: u64,
    largest: u64,
    expired: u64,
    physical_returns: u64,
    expired_classes: [u64; 5],
}

/// This owner belongs to Device, not Context. Private physical query and pipeline
/// owners can survive idle retention without creating a Context cache cycle.
#[derive(Default)]
pub(crate) struct Cache(Mutex<Idle>);

pub(super) struct Lease {
    template: Option<Template>,
    cache: Arc<Cache>,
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
                .0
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
            if selected.is_none() {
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
                    .0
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
            .0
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
        template.physically_retired = false;
        Product {
            command: template.command.buffer(),
            preprocess,
            timestamps: template.timestamps.clone(),
            recorded,
            lease: Lease {
                template: Some(template),
                cache: self.clone(),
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
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let Some(template) = self.template.take() else {
            return;
        };
        let mut discarded = Vec::new();
        if let Ok(mut idle) = self.cache.0.lock() {
            idle.physical_returns += u64::from(template.physically_retired);
            let expired = template.identity.expired();
            if expired != 0 {
                idle.note_expired(expired);
                return;
            }
            if template.total_bytes() > IDLE_BYTES {
                idle.unretained += 1;
                return;
            }
            idle.returned += 1;
            idle.add_charge(&template);
            let recency = template.recency();
            idle.recency.insert(recency);
            if let Some(exact) = &template.exact {
                idle.exact.insert(exact.key.clone(), recency);
            }
            idle.rows.entry(template.hash).or_default().push(template);
            while idle.bytes > IDLE_BYTES {
                let (_, hash, command) = idle.recency.pop_first().unwrap();
                let rows = idle.rows.get_mut(&hash).unwrap();
                let index = rows
                    .iter()
                    .position(|row| row.command.buffer().as_raw() == command)
                    .unwrap();
                let old = rows.swap_remove(index);
                if rows.is_empty() {
                    idle.rows.remove(&hash);
                }
                idle.remove(&old);
                idle.evicted += 1;
                discarded.push(old);
            }
        }
        // No native destruction under the short ownership-transfer lock.
        drop(discarded);
    }
}

impl Idle {
    fn report(&mut self, work: &mut [u64; WORK]) {
        work[26] = std::mem::take(&mut self.evicted);
        work[27] = std::mem::take(&mut self.returned);
        work[28] = std::mem::take(&mut self.unretained);
        work[29] = self.bytes;
        work[30] = self.largest;
        work[31] = self.live;
        work[32] = std::mem::take(&mut self.expired);
        work[33] = std::mem::take(&mut self.physical_returns);
        work[34..39].copy_from_slice(&std::mem::take(&mut self.expired_classes));
        work[39] = self.fixed_bytes;
    }

    fn add_charge(&mut self, template: &Template) {
        self.bytes += template.private_bytes();
        for &(owner, bytes) in &template.identity.charges {
            let charge = self.shared.entry(owner).or_insert((0, bytes));
            if charge.0 == 0 {
                self.bytes += bytes;
                self.fixed_bytes += bytes;
            }
            charge.0 += 1;
        }
    }

    fn remove_charge(&mut self, template: &Template) {
        self.bytes -= template.private_bytes();
        for &(owner, _) in &template.identity.charges {
            let charge = self.shared.get_mut(&owner).unwrap();
            charge.0 -= 1;
            if charge.0 == 0 {
                self.bytes -= charge.1;
                self.fixed_bytes -= charge.1;
                self.shared.remove(&owner);
            }
        }
    }

    fn note_expired(&mut self, classes: u8) {
        self.expired += 1;
        for (bit, count) in self.expired_classes.iter_mut().enumerate() {
            *count += u64::from(classes & (1 << bit) != 0);
        }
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

    fn recency(&self) -> (u64, u64, u64) {
        (self.last_use, self.hash, self.command.buffer().as_raw())
    }
}

impl Drop for Template {
    fn drop(&mut self) {
        if let Some(cache) = self.registry.upgrade()
            && let Ok(mut idle) = cache.0.lock()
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
