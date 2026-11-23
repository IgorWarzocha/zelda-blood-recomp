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
use ash::vk;
use data::Table;
use plan::Input;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

const IDLE_BYTES: u64 = 256 * 1024 * 1024;
pub(super) const WORK: usize = 32;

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
}

#[derive(Default)]
struct Idle {
    rows: HashMap<u64, Vec<Template>>,
    bytes: u64,
    active: HashMap<u64, Vec<Weak<identity::Identity>>>,
    live: u64,
    returned: u64,
    evicted: u64,
    unretained: u64,
    largest: u64,
}

/// This owner belongs to Device, not Context. Private physical query and pipeline
/// owners can survive idle retention without creating a Context cache cycle.
#[derive(Default)]
pub(crate) struct Cache(Mutex<Idle>);

pub(super) struct Lease {
    template: Option<Template>,
    cache: Arc<Cache>,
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
        let prior = {
            let mut idle = self
                .0
                .lock()
                .map_err(|_| Error::Invalid("retained tape cache poisoned"))?;
            let selected = idle.rows.get_mut(&input.hash).and_then(|rows| {
                rows.iter()
                    .position(|row| row.identity.matches(&input))
                    .map(|index| rows.swap_remove(index))
            });
            if selected.is_none() {
                let reason = idle
                    .active
                    .get(&input.hash)
                    .into_iter()
                    .flatten()
                    .filter_map(Weak::upgrade)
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
            if let Some(template) = &selected {
                idle.bytes -= template.bytes;
            }
            if idle.rows.get(&input.hash).is_some_and(Vec::is_empty) {
                idle.rows.remove(&input.hash);
            }
            selected
        };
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
            },
        }))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let Some(template) = self.template.take() else {
            return;
        };
        if template.bytes > IDLE_BYTES {
            if let Ok(mut idle) = self.cache.0.lock() {
                idle.unretained += 1;
            }
            return;
        }
        let mut discarded = Vec::new();
        if let Ok(mut idle) = self.cache.0.lock() {
            idle.returned += 1;
            while idle.bytes + template.bytes > IDLE_BYTES {
                let Some(key) = idle.rows.keys().next().copied() else {
                    break;
                };
                if let Some(rows) = idle.rows.remove(&key) {
                    idle.bytes -= rows.iter().map(|row| row.bytes).sum::<u64>();
                    idle.evicted += rows.len() as u64;
                    discarded.extend(rows);
                }
            }
            idle.bytes += template.bytes;
            idle.rows.entry(template.hash).or_default().push(template);
        }
        // No native destruction under the short ownership-transfer lock.
        drop(discarded);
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
