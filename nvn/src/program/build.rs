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
            client_plan: Default::default(),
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
        Ok(Program(Arc::new(Self {
            source,
            _bridges: bridges,
            _launches: replacements,
            _report_cuts: report_cuts,
            gate,
            gate_original: None,
            tail,
            product: Product::Ready(Encoding {
                samples: recorded.samples,
                _tapes: recorded.tapes,
                tape_work,
                generated_work: recorded.generated_work,
                generated_refusals: recorded.generated_refusals,
                native_work: recorded.native_work,
                last_generated_use: AtomicU64::new(0),
                rendering_work: recorded.rendering_work,
                rendering_cuts: recorded.rendering_cuts,
                draw_commands_removed: recorded.draw_commands_removed,
                query_work: recorded.query_work,
                report_work: recorded.report_work,
                _reports: recorded.reports,
                report_cuts: recorded.report_cuts,
                dependency_work: recorded.dependency_work,
                copy_work: recorded.copy_work,
                detile_work: recorded.detile_work,
                depth_route_ids: recorded.depth_route_ids,
                buffer_work: recorded.buffer_work,
                has_shaders: recorded.has_shaders || !recorded.scene.is_empty(),
                scene: recorded.scene,
                timestamps,
                slots: commands.slots,
                commands: commands.handles,
                generated_commands: commands.generated,
                writes: recorded.writes,
                seed_images: recorded.seed_images,
                window_writes: recorded.window_writes,
                image_publication: [recorded.published_reads, recorded.reader_releases],
                linked_used: AtomicBool::new(false),
            }),
            ctx: ctx.clone(),
            checked: AtomicU64::new(revision),
            observation: Default::default(),
            client_plan: Default::default(),
        })))
    }
}
