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
    sync::{Arc, Mutex},
};

const IDLE_BYTES: u64 = 256 * 1024 * 1024;
pub(super) const WORK: usize = 15;

struct Template {
    // The primary dies before any resource whose physical address it embeds.
    command: command::Command,
    identity: identity::Identity,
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
                let Some(template) = record::record(ctx, &input, timestamps, engine.clone())?
                else {
                    work[14] = 1;
                    return Ok(None);
                };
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
        } else {
            work[4] = input.records.len() as u64
                + input.draws.len() as u64 * 4
                + template.tables.iter().map(Table::input_bytes).sum::<u64>();
            work[5] = work[4];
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
            return;
        }
        let mut discarded = Vec::new();
        if let Ok(mut idle) = self.cache.0.lock() {
            while idle.bytes + template.bytes > IDLE_BYTES {
                let Some(key) = idle.rows.keys().next().copied() else {
                    break;
                };
                if let Some(rows) = idle.rows.remove(&key) {
                    idle.bytes -= rows.iter().map(|row| row.bytes).sum::<u64>();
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
