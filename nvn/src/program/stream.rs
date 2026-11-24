//! The sealed command encoder is shared by ordinary and sampled commands.
use super::{
    Source, buffers, compare_batch, dependencies,
    encode::record_op,
    images::Images,
    ordered, outputs,
    probe::Marks,
    regions::{Entry, Regions},
    rendering::{Command, Cut, Cuts, Rendering},
    window_trace,
};
use crate::{
    Error,
    commands::Op,
    context::Context,
    hazards::{Hazards, Uses, access},
    surface::Surface,
};
use ash::vk;
use std::sync::Arc;
pub(super) mod commands;
mod summary;
use commands::Chain;
use summary::Summary;
mod recording;
mod tiling;
use recording::record_prepared;

#[derive(Clone, Copy)]
pub(super) struct Stream<'a> {
    pub source: &'a Source,
    pub bridges: &'a [(usize, Vec<Op>)],
    pub launches: &'a [Op],
    pub gate: Option<&'a crate::predicate::Gate>,
    pub report_cuts: &'a [usize],
}

pub(super) struct Recorded {
    pub samples: Arc<crate::samples::Effects>,
    pub generated: Vec<Arc<crate::generated::Run>>,
    pub generated_work: [u64; 10],
    pub generated_refusals: [u64; 9],
    pub native_work: [u64; 10],
    pub rendering_work: [u64; super::rendering::WORK],
    pub rendering_cuts: Cuts,
    pub draw_commands_removed: [u64; 6],
    pub query_work: outputs::Work,
    pub report_work: outputs::ReportWork,
    pub reports: Vec<outputs::ReportBatch>,
    pub report_cuts: Vec<super::observation::ReportCut>,
    pub compare_tables: Vec<crate::allocation::Span>,
    pub dependency_work: [u64; 12],
    pub copy_work: [u64; 5],
    pub detile_work: [u64; 2],
    pub buffer_work: [u64; 4],
    pub writes: Vec<Surface>,
    pub seed_images: Vec<Surface>,
    pub has_shaders: bool,
    pub scene: Vec<Arc<crate::scene::SceneOp>>,
    pub window_writes: window_trace::Writes,
    pub published_reads: u64,
    pub reader_releases: u64,
}

pub(super) fn record<'a>(
    ctx: &Context,
    streams: impl Iterator<Item = Stream<'a>> + Clone,
    cmd: vk::CommandBuffer,
    timestamps: &super::timestamps::Batches,
    marks: Option<Marks>,
    query_slots: Option<&[crate::samples::query::Query]>,
    allow_generated: bool,
) -> Result<Recorded, Error> {
    if allow_generated {
        return Err(Error::Invalid(
            "borrowed command cannot contain generated regions",
        ));
    }
    let prepared = Prepared::new(ctx, streams.clone(), false, false)?;
    let mut chain = Chain::new(ctx, Some(cmd), vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
    record_prepared(
        ctx,
        streams,
        &mut chain,
        timestamps,
        marks,
        query_slots,
        prepared,
    )
}

pub(super) fn record_owned<'a>(
    ctx: &Context,
    streams: impl Iterator<Item = Stream<'a>> + Clone,
    timestamps: &super::timestamps::Batches,
    allow_generated: bool,
) -> Result<(commands::Commands, Recorded), Error> {
    let prepared = Prepared::new(ctx, streams.clone(), allow_generated, true)?;
    let flags = if prepared.one_time {
        vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT
    } else if prepared.regions.selected.is_empty() {
        vk::CommandBufferUsageFlags::SIMULTANEOUS_USE
    } else {
        vk::CommandBufferUsageFlags::empty()
    };
    let mut chain = Chain::new(ctx, None, flags);
    let recorded = record_prepared(ctx, streams, &mut chain, timestamps, None, None, prepared)?;
    Ok((chain.finish(), recorded))
}

pub(super) struct Prepared<'a> {
    pub entries: Vec<Entry<'a>>,
    pub regions: Regions<'a>,
    pub one_time: bool,
}

impl<'a> Prepared<'a> {
    pub fn new(
        ctx: &Context,
        streams: impl Iterator<Item = Stream<'a>> + Clone,
        allow_generated: bool,
        allow_report_cuts: bool,
    ) -> Result<Self, Error> {
        let one_time = streams.clone().any(|s| s.source.metadata().has_scene);
        let mut entries = streams
            .enumerate()
            .flat_map(|(source, stream)| {
                ordered::interleaved_positions(stream.source, stream.bridges, stream.launches).map(
                    move |(op, original, index)| Entry {
                        source,
                        op,
                        gate: if original { stream.gate } else { None },
                        report_cut: original && stream.report_cuts.binary_search(&index).is_ok(),
                    },
                )
            })
            .collect::<Vec<_>>();
        let regions = Regions::prepare(ctx, &entries, allow_generated)?;
        super::observation::qualify_report_cuts(
            &mut entries,
            allow_report_cuts && regions.selected.is_empty(),
        );
        Ok(Self {
            entries,
            regions,
            one_time,
        })
    }
}

impl<'a> Stream<'a> {
    pub fn ops(self) -> impl Iterator<Item = &'a Op> {
        self.gated_ops().map(|(op, _)| op)
    }

    pub fn gated_ops(self) -> impl Iterator<Item = (&'a Op, Option<&'a crate::predicate::Gate>)> {
        ordered::interleaved(self.source, self.bridges, self.launches)
            .map(move |(op, original)| (op, if original { self.gate } else { None }))
    }
}
