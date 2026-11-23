//! Retired whole-programme slots separate native structure from current input authority.
mod command;
mod data;
mod facts;
mod identity;
mod outputs;
mod plan;
mod record;
use super::{
    stream::{Recorded, Stream},
    timestamps::Batches,
};
use crate::{
    Error,
    context::Context,
    generated::{Run, storage::Storage},
    timestamp::Engine,
};
use ash::vk::{self, Handle};
use data::Table;
use plan::Input;
use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex, Weak},
};

const IDLE_BYTES: u64 = 256 * 1024 * 1024;
pub(super) const WORK: usize = 34;

struct Template {
    // The primary dies before any resource whose physical address it embeds.
    command: command::Command,
    identity: Arc<identity::Identity>,
    registry: Weak<Cache>,
    facts: facts::Facts,
    timestamps: Batches,
    runs: Vec<Arc<Run>>,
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
    clock: u64,
    bytes: u64,
    active: HashMap<u64, Vec<Weak<identity::Identity>>>,
    live: u64,
    returned: u64,
    evicted: u64,
    unretained: u64,
    largest: u64,
    expired: u64,
    physical_returns: u64,
}

/// This owner belongs to Device, not Context. Private physical query and pipeline
/// owners can survive idle retention without creating a Context cache cycle.
#[derive(Default)]
pub(crate) struct Cache(Mutex<Idle>);

pub(super) struct Lease {
    template: Option<Template>,
    cache: Arc<Cache>,
    physically_retired: bool,
}

pub(super) struct Product {
    pub lease: Lease,
    pub command: vk::CommandBuffer,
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
        let Some(engine) = clock else {
            work[13] = 1;
            return Ok(None);
        };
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
                    .position(|row| row.identity.matches(&input))
                    .map(|index| rows.swap_remove(index))
            });
            for template in discarded.iter().chain(selected.iter()) {
                idle.bytes -= template.bytes;
                idle.recency.remove(&template.recency());
            }
            idle.expired += discarded.len() as u64;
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
            work[26] = std::mem::take(&mut idle.evicted);
            work[27] = std::mem::take(&mut idle.returned);
            work[28] = std::mem::take(&mut idle.unretained);
            work[29] = idle.bytes;
            work[30] = idle.largest;
            work[31] = idle.live;
            if idle.rows.get(&input.hash).is_some_and(Vec::is_empty) {
                idle.rows.remove(&input.hash);
            }
            work[32] = std::mem::take(&mut idle.expired);
            work[33] = std::mem::take(&mut idle.physical_returns);
            (selected, last_use)
        };
        // Expired fixed operands cannot be revived; release native owners unlocked.
        drop(discarded);
        let reused = prior.is_some();
        let mut template = match prior {
            Some(template) => template,
            None => {
                let timestamps = Batches::new(streams.map(|stream| stream.source), Some(engine))?;
                let Some(mut template) = record::record(ctx, &input, timestamps, engine.clone())?
                else {
                    work[14] = 1;
                    return Ok(None);
                };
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
                idle.largest = idle.largest.max(template.bytes);
                template
            }
        };
        template.last_use = last_use;
        work[usize::from(reused)] = 1;
        work[2] = input.draws.len() as u64;
        work[3] = input.entries.len() as u64;
        if reused {
            for (run, draw) in template.runs.iter_mut().zip(&input.draws) {
                let counts = Arc::get_mut(run)
                    .ok_or(Error::Invalid("retired tape stream still shared"))?
                    .update(&input.records[draw.records.clone()], 1)?;
                work[4] += counts[0];
                work[5] += counts[1];
            }
            for table in &mut template.tables {
                let counts = table.update(&input.entries)?;
                work[4] += counts[0];
                work[5] += counts[1];
            }
            work[17] = work[4];
            work[18] = work[5];
        } else {
            for run in &template.runs {
                let counts = run.publication();
                work[4] += counts[0];
                work[5] += counts[1];
            }
            let table_bytes = template.tables.iter().map(Table::input_bytes).sum::<u64>();
            work[4] += table_bytes;
            work[5] += table_bytes;
            work[15] = work[4];
            work[16] = work[5];
        }
        let recorded = template.facts.recorded(&input, reused);
        Ok(Some(Product {
            command: template.command.buffer,
            timestamps: template.timestamps.clone(),
            recorded,
            lease: Lease {
                template: Some(template),
                cache: self.clone(),
                physically_retired: false,
            },
        }))
    }
}

impl Lease {
    pub(super) fn mark_physical_retirement(&mut self) {
        self.physically_retired = true;
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let Some(template) = self.template.take() else {
            return;
        };
        let mut discarded = Vec::new();
        if let Ok(mut idle) = self.cache.0.lock() {
            idle.physical_returns += u64::from(self.physically_retired);
            if !template.identity.live() {
                idle.expired += 1;
                return;
            }
            if template.bytes > IDLE_BYTES {
                idle.unretained += 1;
                return;
            }
            idle.returned += 1;
            idle.bytes += template.bytes;
            idle.recency.insert(template.recency());
            idle.rows.entry(template.hash).or_default().push(template);
            while idle.bytes > IDLE_BYTES {
                let (_, hash, command) = idle.recency.pop_first().unwrap();
                let rows = idle.rows.get_mut(&hash).unwrap();
                let index = rows
                    .iter()
                    .position(|row| row.command.buffer.as_raw() == command)
                    .unwrap();
                let old = rows.swap_remove(index);
                if rows.is_empty() {
                    idle.rows.remove(&hash);
                }
                idle.bytes -= old.bytes;
                idle.evicted += 1;
                discarded.push(old);
            }
        }
        // No native destruction under the short ownership-transfer lock.
        drop(discarded);
    }
}

impl Template {
    fn recency(&self) -> (u64, u64, u64) {
        (self.last_use, self.hash, self.command.buffer.as_raw())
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
