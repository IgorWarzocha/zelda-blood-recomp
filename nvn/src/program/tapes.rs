//! One retired native product serves complete programmes and embedded draw spans.
mod command;
mod compares;
pub(super) mod data;
mod draws;
mod exact;
mod facts;
mod gates;
mod identity;
mod idle;
mod images;
mod matching;
mod native;
mod plan;
mod prepare;
mod queries;
mod record;
mod regions;
mod returns;
use super::{
    outputs::COHORT_WORK,
    stream::{Recorded, Stream},
    timestamps::Batches,
};
use crate::{
    Error,
    generated::{TapeActions, changes, storage::Storage},
    retirement::pressure::{Pressure, Ticket},
    timestamp::Engine,
};
use ash::vk;
pub(crate) use command::Recycler as CommandRecycler;
use data::Table;
use identity::Identity;
use idle::Idle;
pub(super) use prepare::draw_count;
pub(crate) use returns::Returns;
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
    exact: Option<exact::Key>,
    timestamps: Batches,
    actions: Option<TapeActions>,
    tables: Vec<Table>,
    _predicate: Storage,
    _engine: Option<Arc<Engine>>,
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
    copy_engine: Mutex<Option<Arc<crate::predicate::Engine>>>,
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

pub(super) enum Preparation<'a> {
    Retained(Product),
    Ordinary(super::stream::Prepared<'a>),
}

impl Cache {
    pub(crate) fn new(reclaim: Arc<Pressure>) -> Self {
        Self {
            idle: Default::default(),
            reclaim,
            copy_engine: Default::default(),
        }
    }

    pub(super) fn copy_engine(
        &self,
        ctx: &Arc<crate::context::Context>,
    ) -> Result<Arc<crate::predicate::Engine>, Error> {
        let mut slot = self
            .copy_engine
            .lock()
            .map_err(|_| Error::Invalid("tape copy engine poisoned"))?;
        if let Some(engine) = slot.as_ref() {
            return Ok(engine.clone());
        }
        let engine = crate::predicate::Engine::new_copy_engine(ctx)?;
        *slot = Some(engine.clone());
        Ok(engine)
    }

    pub(crate) fn refresh(&self, local: Option<[u64; 2]>, host: Option<u64>) -> Result<(), Error> {
        let mut idle = self
            .idle
            .lock()
            .map_err(|_| Error::Invalid("retained tape cache poisoned"))?;
        if self.reclaim.ticket()?.is_some() {
            return Ok(());
        }
        let discarded = idle.refresh(local, host);
        self.must_reclaim(idle, discarded, "budget")?;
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
        let discarded = idle.evict_for_allocation();
        self.must_reclaim(idle, discarded, "allocation")
    }

    pub(crate) fn wait_reclaim_step(&self, ticket: &mut Ticket) -> Result<bool, Error> {
        self.reclaim.wait_step(ticket)
    }

    fn must_reclaim(
        &self,
        mut idle: std::sync::MutexGuard<'_, Idle>,
        discarded: Vec<Template>,
        reason: &'static str,
    ) -> Result<Option<Ticket>, Error> {
        if discarded.is_empty() {
            return Ok(None);
        }
        let charge = idle.reclaim_bytes(&discarded);
        let bytes = charge.marginal();
        let count = discarded.len();
        match self.reclaim.enqueue(discarded, bytes) {
            Ok(worker) => {
                idle.retain_reclaim(worker, charge);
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

    fn product(
        self: &Arc<Self>,
        mut template: Template,
        reused: bool,
        work: &mut [u64; WORK],
        changes: Option<Box<changes::Changes>>,
    ) -> Product {
        work[usize::from(reused)] = 1;
        work[2] = template.identity.draws.len() as u64 + template.identity.native_draws;
        work[3] = template.identity.kinds.len() as u64;
        work[44] = template.identity.dispatches;
        work[45] = template.identity.replicas;
        let preprocess = template
            .command
            .preprocess()
            .filter(|_| !template.preprocessed);
        work[40] = u64::from(preprocess.is_some());
        work[41] = if preprocess.is_some() {
            template
                .actions
                .as_ref()
                .map_or(0, TapeActions::explicit_draws)
        } else {
            0
        };
        work[42] = if preprocess.is_none() {
            template
                .actions
                .as_ref()
                .map_or(0, TapeActions::explicit_draws)
        } else {
            0
        };
        let recorded = template.facts.recorded(&template.identity, reused);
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
    pub(super) fn preprocess_draws(&self) -> u64 {
        self.template
            .as_ref()
            .filter(|template| !template.preprocessed)
            .map_or(0, |template| {
                template
                    .actions
                    .as_ref()
                    .map_or(0, TapeActions::explicit_draws)
            })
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
        self.bytes
            + self
                .exact
                .as_deref()
                .map_or(0, |key| std::mem::size_of_val(key) as u64)
    }
}

impl Drop for Template {
    fn drop(&mut self) {
        if let Some(cache) = self.registry.upgrade()
            && let Ok(mut idle) = cache.idle.lock()
        {
            idle.end_loan(self);
            idle.live -= 1;
        }
    }
}
