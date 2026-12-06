//! One retired native product serves complete programmes and embedded draw spans.
mod command;
mod compares;
pub(super) mod data;
mod draws {
    //! Admit each exact action shape once to the private whole-tape arena.
    use super::super::stream::Entry;
    use super::identity::{Identity, Kind};
    use crate::{Error, context::Context, generated::TapeActions};
    use std::sync::Arc;

    pub(super) struct Draws {
        pub actions: Option<TapeActions>,
        pub publication: [u64; 2],
        pub root_work: [u64; 6],
    }

    impl Draws {
        pub fn new(
            ctx: &Arc<Context>,
            entries: &[Entry<'_>],
            input: &Identity,
        ) -> Result<Option<Self>, Error> {
            if input.draws.is_empty() {
                return Ok(Some(Self {
                    actions: None,
                    publication: [0; 2],
                    root_work: [0; 6],
                }));
            }
            let inputs = input.draws.iter().enumerate().map(|(i, &at)| {
                let launch = input.launch(entries, i);
                let Kind::Draw { count, gate, .. } = input.kinds[at] else {
                    unreachable!()
                };
                (launch, gate.is_none(), count)
            });
            let Some(mut actions) = TapeActions::new(ctx, input.regions, inputs)? else {
                return Ok(None);
            };
            let mut root_work = [0; 6];
            let (publication, _) = actions.publish(
                (0..input.draws.len()).map(|i| input.launch(entries, i)),
                None,
                &mut root_work,
            )?;
            Ok(Some(Self {
                actions: Some(actions),
                publication,
                root_work,
            }))
        }
    }
}
mod facts {
    //! Immutable private query effects and weak publication targets accompany replay.
    use super::super::{outputs, rendering::Cuts, stream::Recorded};
    use crate::{
        WeakSurface,
        samples::Effects,
        surface::{Image, Surface},
    };
    use std::sync::{Arc, Weak};

    pub(super) struct Facts {
        pub samples: Arc<Effects>,
        pub rendering: [u64; super::super::rendering::WORK],
        pub cuts: Cuts,
        pub query: outputs::Work,
        pub reports: outputs::ReportWork,
        pub dependencies: [u64; 12],
        pub copies: [u64; 5],
        pub buffers: [u64; 4],
        pub published_reads: u64,
        pub writes: Vec<Weak<Image>>,
        // Initializers belong to new image incarnations. Admission can consume an
        // armed seed but never rearm it, so matched fixed owners lend this one list.
        pub seeds: Box<[WeakSurface]>,
    }

    impl Facts {
        pub fn recorded(&self, input: &super::identity::Identity, reused: bool) -> Recorded {
            let draws = input.draws.len() as u64;
            let mut native = [0; 10];
            native[usize::from(reused)] = 1;
            native[8] = self.samples.slots.len() as u64;
            Recorded {
                samples: self.samples.clone(),
                pass_timing: None,
                execution_bytes: Vec::new(),
                tapes: Vec::new(),
                generated_work: [
                    draws,
                    input.regions,
                    draws,
                    input.record_bytes,
                    0,
                    0,
                    0,
                    0,
                    0,
                    input.regions,
                ],
                generated_refusals: [0; 9],
                native_work: native,
                rendering_work: self.rendering,
                rendering_cuts: self.cuts,
                draw_commands_removed: [0; 6],
                query_work: self.query,
                report_work: self.reports,
                reports: Vec::new(),
                deferred_outputs: None,
                report_cuts: Vec::new(),
                dependency_work: self.dependencies,
                sample_policy_work: [0; 3],
                op_work: [0; 7],
                copy_work: self.copies,
                detile_work: Default::default(),
                depth_route_ids: Box::default(),
                buffer_work: self.buffers,
                writes: self
                    .writes
                    .iter()
                    .map(|image| Surface(image.upgrade().expect("matched tape target")))
                    .collect(),
                seed_images: self
                    .seeds
                    .iter()
                    .filter_map(WeakSurface::upgrade)
                    .filter(|surface| surface.pending_seed().is_some())
                    .collect(),
                has_shaders: true,
                scene: Vec::new(),
                published_reads: self.published_reads,
                reader_releases: self.writes.len() as u64,
            }
        }
    }
}
mod gates {
    //! Qualify the invocation's real gate equivalence once. Tape candidates lend
    //! their recorded positions, never the old invocation's private result leases.
    use super::super::stream::Entry;
    use crate::commands::Op;
    use std::collections::HashMap;

    const NONE: u32 = u32::MAX;

    #[derive(Default)]
    pub(super) struct Gates {
        pub(super) first: Vec<usize>,
        slots: Vec<u32>,
    }

    impl Gates {
        pub(super) fn slot(&self, at: usize) -> Option<u32> {
            self.slots.get(at).copied().filter(|&slot| slot != NONE)
        }
    }

    pub(super) struct Capture {
        gates: Gates,
        identities: Option<HashMap<usize, u32>>,
        len: usize,
    }

    impl Capture {
        pub(super) fn new(len: usize) -> Self {
            Self {
                gates: Gates::default(),
                identities: None,
                len,
            }
        }

        pub(super) fn observe(&mut self, at: usize, entry: Entry<'_>) {
            let key = match entry.op {
                Op::Compare(compare) => Some(compare.gate_identity()),
                Op::Launch(_) => entry.gate.map(|gate| gate as *const _ as usize),
                _ => None,
            };
            if let Some(key) = key {
                if self.gates.slots.is_empty() {
                    self.gates.slots = Vec::with_capacity(self.len);
                    self.gates.slots.resize(at, NONE);
                }
                let slot = *self
                    .identities
                    .get_or_insert_with(HashMap::new)
                    .entry(key)
                    .or_insert_with(|| {
                        let slot =
                            u32::try_from(self.gates.first.len()).expect("tape gate ordinal");
                        self.gates.first.push(at);
                        slot
                    });
                self.gates.slots.push(slot);
            } else if !self.gates.slots.is_empty() {
                self.gates.slots.push(NONE);
            }
        }

        pub(super) fn finish(self) -> Gates {
            self.gates
        }
    }
}
mod identity;
mod idle;
mod matching;
mod native;
mod prepare;
mod queries;
mod record;
mod returns {
    //! Publish completed, exclusive loans before lookup. A rejected or displaced
    //! executable leaves the directory here, but its destructor belongs to the
    //! physical retirement cohort, never the next caller of the tape index.
    use super::{Cache, Lease, Template};
    use std::sync::Arc;

    #[derive(Default)]
    pub(crate) struct Returns(Vec<(Arc<Cache>, Vec<Template>)>);

    pub(crate) struct Discarded {
        _owners: Vec<Template>,
        pub(crate) owners: usize,
        pub(crate) tape_bytes: u64,
    }

    impl Returns {
        pub(in crate::program) fn collect(&mut self, loan: &mut Lease) {
            let Some(mut template) = loan.template.take() else {
                return;
            };
            // Physical retirement guarantees no in-flight GPU reads/writes of
            // this tape's timestamp slots or tape-local consumed sample slots.
            template.timestamps.host_reset();
            template.facts.samples.host_reset_consumed();
            template.physically_retired = true;
            template.preprocessed = true;
            template.protected |= loan.reused;
            match self.0.last_mut() {
                Some((cache, templates)) if Arc::ptr_eq(cache, &loan.cache) => {
                    templates.push(template);
                }
                _ => self.0.push((loan.cache.clone(), vec![template])),
            }
        }

        pub(crate) fn publish(self) -> Discarded {
            let mut discarded = Vec::new();
            for (cache, templates) in self.0 {
                match cache.idle.lock() {
                    Ok(mut idle) => {
                        for template in templates {
                            discarded.extend(idle.give(template));
                        }
                    }
                    // A poisoned cache cannot lend a new executable. Preserve
                    // the ordinary decline and retire these original owners.
                    Err(_) => discarded.extend(templates),
                };
            }
            let tape_bytes = discarded.iter().map(Template::total_bytes).sum();
            Discarded {
                owners: discarded.len(),
                tape_bytes,
                _owners: discarded,
            }
        }
    }
}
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
    exact: Option<idle::SourceKey>,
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
    pub secondary: bool,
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
        let secondary = template.command.is_secondary();
        Product {
            command: template.command.buffer(),
            preprocess,
            secondary,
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
