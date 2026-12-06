//! Build immutable physical products from their original ordered sources.
use super::*;

impl Compiled {
    pub fn finish(
        r: Recording,
        clock: Option<&Arc<crate::timestamp::Engine>>,
        window_extent: Option<[u32; 2]>,
        mode: RecordingMode,
        pipelines_ready: bool,
        admission_error: Option<Error>,
    ) -> Result<Program, Error> {
        let (source, footprint, ctx, revision) =
            Source::detach(r, window_extent, pipelines_ready, admission_error);
        Self::prepare(source, footprint, &ctx, revision, clock, mode)
    }

    pub(super) fn prepare(
        source: Arc<Source>,
        footprint: crate::footprint::Footprint,
        ctx: &Arc<Context>,
        revision: u64,
        clock: Option<&Arc<crate::timestamp::Engine>>,
        mode: RecordingMode,
    ) -> Result<Program, Error> {
        source.seal(footprint);
        if !source.metadata().late_launches.is_empty()
            || matches!(mode, RecordingMode::Ordered)
                && (source.can_record_independently() || !source.executables_admitted())
        {
            return Ok(Self::unencoded(
                source,
                ctx.clone(),
                revision,
                Product::Linking(Some(Box::default())),
            ));
        }
        Self::build(ctx, source, Vec::new(), Vec::new(), revision, clock)
    }

    pub(super) fn unencoded(
        source: Arc<Source>,
        ctx: Arc<Context>,
        revision: u64,
        product: Product,
    ) -> Program {
        Program(Arc::new(Self {
            source,
            _bridges: Vec::new(),
            _launches: LaunchOps::default(),
            _report_cuts: Box::default(),
            gate: crate::predicate::Gates::None,
            gate_original: None,
            tail: Box::default(),
            product,
            ctx,
            checked: AtomicU64::new(revision),
            observation: Default::default(),
        }))
    }

    pub(super) fn build(
        ctx: &Arc<Context>,
        source: Arc<Source>,
        bridges: Vec<(usize, Vec<Op>)>,
        replacements: Vec<Op>,
        revision: u64,
        clock: Option<&Arc<crate::timestamp::Engine>>,
    ) -> Result<Program, Error> {
        Self::build_streams(
            ctx,
            fusion::Fragment {
                source,
                bridges,
                launches: LaunchOps::Ordered(replacements),
                gate: crate::predicate::Gates::None,
                report_cuts: Box::default(),
            },
            Box::default(),
            revision,
            clock,
            None,
        )
    }

    pub(super) fn build_chunk_ready(
        ctx: &Arc<Context>,
        source: Arc<Source>,
        revision: u64,
        clock: Option<&Arc<crate::timestamp::Engine>>,
        tapes: Option<&Arc<tapes::Cache>>,
        defer_tail_outputs: bool,
    ) -> Result<Program, Error> {
        let entry_mode = if fusion::source_is_readonly_buffers(&source) {
            stream::EntryBarrierMode::SkipReadonly
        } else {
            stream::EntryBarrierMode::Normal
        };
        let (result, _released) =
            stream::with_ordered_encoding(false, defer_tail_outputs, entry_mode, || {
                Self::build_streams(
                    ctx,
                    fusion::Fragment {
                        source,
                        bridges: Vec::new(),
                        launches: LaunchOps::default(),
                        gate: crate::predicate::Gates::None,
                        report_cuts: Box::default(),
                    },
                    Box::default(),
                    revision,
                    clock,
                    tapes,
                )
            });
        result
    }

    pub(super) fn readonly_entry_barrier(
        ctx: &Arc<Context>,
        revision: u64,
    ) -> Result<Program, Error> {
        let mut chain =
            stream::commands::Chain::new(ctx, None, vk::CommandBufferUsageFlags::SIMULTANEOUS_USE);
        let barrier = crate::hazards::BufferScope::readonly_all(&ctx.caps)
            .entry(&ctx.caps)
            .expect("readonly_all entry barrier");
        chain.segment(|cmd| {
            unsafe {
                ctx.vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().memory_barriers(std::slice::from_ref(&barrier)),
                );
            }
            Ok(())
        })?;
        let commands = chain.finish();
        let mut work = WorkSummary::default();
        work.entry_barriers = 1;
        Ok(Program(Arc::new(Self {
            source: Source::empty(),
            _bridges: Vec::new(),
            _launches: LaunchOps::default(),
            _report_cuts: Box::default(),
            gate: crate::predicate::Gates::None,
            gate_original: None,
            tail: Box::default(),
            product: Product::Ready(Encoding {
                work,
                samples: Arc::default(),
                pass_timing: None,
                _tapes: Vec::new(),
                last_generated_use: AtomicU64::new(0),
                has_host_reset_queries: false,
                last_query_use: AtomicU64::new(0),
                queries_dirty: AtomicBool::new(false),
                _reports: Vec::new(),
                deferred_outputs: std::sync::Mutex::new(None),
                execution_bytes: None,
                report_cuts: Vec::new(),
                has_shaders: false,
                scene: Vec::new(),
                timestamps: timestamps::Batches::default(),
                slots: commands.slots,
                commands: commands.handles,
                generated_commands: commands.generated,
                writes: Vec::new(),
                seed_images: Vec::new(),
            }),
            ctx: ctx.clone(),
            checked: AtomicU64::new(revision),
            observation: Default::default(),
        })))
    }

    pub(super) fn build_streams(
        ctx: &Arc<Context>,
        first: fusion::Fragment,
        tail: Box<[fusion::Fragment]>,
        revision: u64,
        clock: Option<&Arc<crate::timestamp::Engine>>,
        tapes: Option<&Arc<tapes::Cache>>,
    ) -> Result<Program, Error> {
        let fusion::Fragment {
            source,
            bridges,
            launches: replacements,
            gate,
            report_cuts,
        } = first;
        let stream = Stream {
            source: &source,
            bridges: &bridges,
            launches: &replacements,
            gate: &gate,
            report_cuts: &report_cuts,
        };
        let streams = std::iter::once(stream).chain(tail.iter().map(|f| f.stream()));
        let mut tape_work = [0; tapes::WORK];
        let preparation = tapes
            .map(|cache| {
                ctx.allocate_required("tape", || {
                    tape_work.fill(0);
                    cache.prepare(ctx, streams.clone(), clock, &mut tape_work)
                })
            })
            .transpose()?;
        let (commands, recorded, timestamps) = if let Some(tapes::Preparation::Retained(product)) =
            preparation
        {
            let handles = product
                .preprocess
                .into_iter()
                .chain([product.command])
                .collect::<Vec<_>>();
            let commands = stream::commands::Commands {
                slots: Vec::new(),
                generated: handles.clone(),
                handles,
            };
            let mut recorded = product.recorded;
            recorded.tapes.push(product.lease);
            (commands, recorded, product.timestamps)
        } else {
            let prepared = match preparation {
                Some(tapes::Preparation::Ordinary(prepared)) => prepared,
                None => stream::Prepared::new(streams.clone(), true),
                Some(tapes::Preparation::Retained(_)) => unreachable!(),
            };
            let timestamps = timestamps::Batches::new(
                std::iter::once(&*source).chain(tail.iter().map(|f| &*f.source)),
                clock,
            )?;
            let (commands, recorded) =
                stream::record_owned(ctx, streams, prepared, &timestamps, tapes, &mut tape_work)?;
            (commands, recorded, timestamps)
        };
        let has_host_reset_queries = crate::timestamp::host_query_reset(ctx)
            && (!recorded.samples.slots.is_empty() || !timestamps.is_empty());
        Ok(Program(Arc::new(Self {
            source,
            _bridges: bridges,
            _launches: replacements,
            _report_cuts: report_cuts,
            gate,
            gate_original: None,
            tail,
            product: Product::Ready(Encoding {
                work: WorkSummary::from_recorded(&recorded),
                samples: recorded.samples,
                pass_timing: recorded.pass_timing,
                _tapes: recorded.tapes,
                last_generated_use: AtomicU64::new(0),
                has_host_reset_queries,
                last_query_use: AtomicU64::new(0),
                queries_dirty: AtomicBool::new(false),
                _reports: recorded.reports,
                deferred_outputs: std::sync::Mutex::new(recorded.deferred_outputs),
                execution_bytes: execution_bytes::Captures::new(recorded.execution_bytes),
                report_cuts: recorded.report_cuts,
                has_shaders: recorded.has_shaders || !recorded.scene.is_empty(),
                scene: recorded.scene,
                timestamps,
                slots: commands.slots,
                commands: commands.handles,
                generated_commands: commands.generated,
                writes: recorded.writes,
                seed_images: recorded.seed_images,
            }),
            ctx: ctx.clone(),
            checked: AtomicU64::new(revision),
            observation: Default::default(),
        })))
    }

    pub(super) fn from_deferred_outputs(
        ctx: &Arc<Context>,
        commands: stream::commands::Commands,
        query_work: outputs::Work,
        report_work: outputs::ReportWork,
        reports: Vec<outputs::ReportBatch>,
        buffer_work: [u64; 4],
        revision: u64,
    ) -> Program {
        let mut work = WorkSummary::default();
        work.query_flushes = query_work[3];
        work.report_dispatches = report_work[0];
        work.wait_copies = report_work[1];
        work.query_values = report_work[2];
        work.buffer_barriers = buffer_work[1];
        Program(Arc::new(Self {
            source: Source::empty(),
            _bridges: Vec::new(),
            _launches: LaunchOps::default(),
            _report_cuts: Box::default(),
            gate: crate::predicate::Gates::None,
            gate_original: None,
            tail: Box::default(),
            product: Product::Ready(Encoding {
                work,
                samples: Arc::default(),
                pass_timing: None,
                _tapes: Vec::new(),
                last_generated_use: AtomicU64::new(0),
                has_host_reset_queries: false,
                last_query_use: AtomicU64::new(0),
                queries_dirty: AtomicBool::new(false),
                _reports: reports,
                deferred_outputs: std::sync::Mutex::new(None),
                execution_bytes: None,
                report_cuts: Vec::new(),
                has_shaders: true,
                scene: Vec::new(),
                timestamps: timestamps::Batches::default(),
                slots: commands.slots,
                commands: commands.handles,
                generated_commands: commands.generated,
                writes: Vec::new(),
                seed_images: Vec::new(),
            }),
            ctx: ctx.clone(),
            checked: AtomicU64::new(revision),
            observation: Default::default(),
        }))
    }
}
