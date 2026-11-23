//! Physical grouping of already linked fragments within one issue cut.
use super::{Compiled, Product, Source, stream::Stream};
use crate::{Device, Error, Program, Submission, commands::Op};
use std::{borrow::Cow, sync::Arc};

const MAX_FRAGMENTS: usize = 32;
pub(super) const MAX_OPS: usize = 128;

pub(super) struct Fragment {
    pub source: Arc<Source>,
    pub bridges: Vec<(usize, Vec<Op>)>,
    pub launches: Vec<Op>,
    pub gate: Option<Arc<crate::predicate::Gate>>,
}

impl Fragment {
    pub fn stream(&self) -> Stream<'_> {
        Stream {
            source: &self.source,
            bridges: &self.bridges,
            launches: &self.launches,
            gate: self.gate.as_deref(),
        }
    }

    fn op_count(&self) -> usize {
        self.source.ops.len() + self.bridges.iter().map(|(_, ops)| ops.len()).sum::<usize>()
    }

    fn can_group(&self) -> bool {
        self.source.can_group()
    }
}

pub(super) enum Linked {
    Cached(Program),
    New(Fragment, Option<Vec<usize>>),
}

/// Build in logical order, preserving any existing physical encodings.
/// A pending run has no Vulkan allocation yet.
pub struct OrderedBatch<'a> {
    original: &'a [Program],
    selected: Vec<Program>,
    next: usize,
    pending: Vec<Fragment>,
    first: usize,
    first_key: Option<Vec<usize>>,
    pending_ops: usize,
    cut: Option<(usize, u64)>,
    failed: bool,
    stats: Stats,
}

#[derive(Default)]
struct Stats {
    linked: usize,
    reused: usize,
    recorded: usize,
    fused: usize,
    source_linkable: usize,
    source_preencoded: usize,
    timestamp_sources: usize,
    scene_sources: usize,
    window_sources: usize,
    oversize_sources: usize,
    linked_preencoded: usize,
    grouped_recordings: usize,
    max_group_members: usize,
    fused_timestamp_sources: usize,
    record_wall_ns: u64,
}

impl Stats {
    fn sources(original: &[Program]) -> Self {
        let mut stats = Self::default();
        if platform::frame_trace::configured() {
            for program in original {
                let source = &program.0.source;
                stats.source_linkable += usize::from(program.needs_linking());
                stats.source_preencoded +=
                    usize::from(matches!(program.0.product, Product::Ready(_)));
                stats.timestamp_sources += usize::from(source.timestamp_count != 0);
                stats.scene_sources += usize::from(source.metadata().has_scene);
                stats.window_sources += usize::from(source.window_extent.is_some());
                stats.oversize_sources += usize::from(source.ops.len() > MAX_OPS);
            }
        }
        stats
    }
}

impl<'a> OrderedBatch<'a> {
    pub fn new(original: &'a [Program]) -> Self {
        Self {
            original,
            selected: Vec::new(),
            next: 0,
            pending: Vec::new(),
            first: 0,
            first_key: None,
            pending_ops: 0,
            cut: None,
            failed: false,
            stats: Stats::sources(original),
        }
    }

    pub fn link(
        &mut self,
        device: &Device,
        index: usize,
        transfers: &[super::AliasTransfer<'_>],
        launches: &[super::LaunchMaterials],
    ) -> Result<bool, Error> {
        let result = self.link_next(device, index, transfers, launches);
        self.failed |= result.is_err();
        result
    }

    fn check_cut(&self, device: &Device) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Invalid("ordered batch linking failed"));
        }
        if let Some((index, revision)) = self.cut {
            if !Arc::ptr_eq(&self.original[index].0.ctx, device.context()) {
                return Err(Error::WrongDevice);
            }
            // The whole alias selection belongs to the same live map cut.
            if revision != device.maps.revision() {
                return Err(Error::StaleMapping);
            }
        }
        Ok(())
    }

    fn link_next(
        &mut self,
        device: &Device,
        index: usize,
        transfers: &[super::AliasTransfer<'_>],
        launches: &[super::LaunchMaterials],
    ) -> Result<bool, Error> {
        self.check_cut(device)?;
        let original = self
            .original
            .get(index)
            .filter(|_| index >= self.next)
            .ok_or(Error::Invalid("ordered batch index"))?;
        let preencoded = matches!(original.0.product, Product::Ready(_));
        let linked = device.link_ordered(original, transfers, launches)?;
        self.cut.get_or_insert((index, device.maps.revision()));
        if self.next != index {
            self.flush(device)?;
            self.selected
                .extend_from_slice(&self.original[self.next..index]);
        }
        self.next = index + 1;
        self.stats.linked += 1;
        self.stats.linked_preencoded += usize::from(preencoded);
        match linked {
            Linked::Cached(program) => {
                self.flush(device)?;
                self.selected.push(program);
                self.stats.reused += 1;
                Ok(true)
            }
            Linked::New(fragment, key) => {
                let count = fragment.op_count();
                let standalone = !fragment.can_group() || count > MAX_OPS;
                if standalone
                    || self.pending.len() == MAX_FRAGMENTS
                    || self.pending_ops + count > MAX_OPS
                {
                    self.flush(device)?;
                }
                if self.pending.is_empty() {
                    self.first = index;
                    self.first_key = key;
                }
                self.pending_ops += count;
                self.pending.push(fragment);
                if standalone {
                    self.flush(device)?;
                }
                Ok(false)
            }
        }
    }

    fn flush(&mut self, device: &Device) -> Result<(), Error> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let members = self.pending.len();
        self.stats.max_group_members = self.stats.max_group_members.max(members);
        if members > 1 {
            self.stats.grouped_recordings += 1;
            self.stats.fused_timestamp_sources += self
                .pending
                .iter()
                .filter(|fragment| fragment.source.timestamp_count != 0)
                .count();
        }
        let first = self.pending.remove(0);
        let tail = if self.pending.is_empty() {
            Box::default()
        } else {
            self.stats.fused += self.pending.len() + 1;
            self.pending.drain(..).collect()
        };
        let fused = !tail.is_empty();
        let begin = platform::frame_trace::configured().then(platform::frame_trace::now_ns);
        let program = Compiled::build_streams(
            device.context(),
            first,
            tail,
            device.maps.revision(),
            device.timestamps.as_ref().map(|clock| &clock.engine),
            true,
        )?;
        if let Some(begin) = begin {
            self.stats.record_wall_ns += platform::frame_trace::now_ns().saturating_sub(begin);
        }
        if let Some(key) = self.first_key.take()
            && !fused
            && program.0.encoding()?.generated_use().is_none()
            && let Product::Linking(cache) = &self.original[self.first].0.product
        {
            cache.insert(key, &program)?;
        }
        self.stats.recorded += 1;
        self.pending_ops = 0;
        self.selected.push(program);
        Ok(())
    }

    pub fn finish(mut self, device: &Device) -> Result<LinkedBatch<'a>, Error> {
        self.check_cut(device)?;
        let programs = if self.next == 0 {
            Cow::Borrowed(self.original)
        } else {
            self.flush(device)?;
            self.selected.extend_from_slice(&self.original[self.next..]);
            Cow::Owned(self.selected)
        };
        Ok(LinkedBatch {
            programs,
            logical: self.original.len(),
            stats: self.stats,
        })
    }
}

/// The linked product cannot escape as a guest-addressable logical program.
pub struct LinkedBatch<'a> {
    programs: Cow<'a, [Program]>,
    logical: usize,
    stats: Stats,
}

impl LinkedBatch<'_> {
    fn accepted(&self, receipt: &Submission) {
        if platform::frame_trace::configured() {
            let physical = self.programs.len();
            let mut first_use = 0;
            let [read_acquires_removed, image_releases] =
                self.programs
                    .iter()
                    .fold([0, 0], |[reads, releases], program| {
                        let [r, w] = program.0.encoding().unwrap().image_publication;
                        [reads + r, releases + w]
                    });
            let mut rendering = [0u64; 9];
            let mut draw_commands_removed = [0u64; 6];
            let mut cuts = [0u64; 7];
            let mut query = [0u64; 5];
            let mut reports = [0u64; 7];
            let mut dependencies = [0u64; 12];
            let mut copies = [0u64; 5];
            let mut generated = [0u64; 10];
            let mut generated_new = [0u64; 2];
            let mut generated_refusals = [0u64; 7];
            let mut native_work = [0u64; 10];
            for program in self.programs.iter() {
                let encoding = program.0.encoding().unwrap();
                for (sum, value) in generated.iter_mut().zip(encoding.generated_work) {
                    *sum += value;
                }
                for (sum, value) in generated_refusals
                    .iter_mut()
                    .zip(encoding.generated_refusals)
                {
                    *sum += value;
                }
                if encoding.first_linked_use() {
                    first_use += 1;
                    generated_new[0] += encoding.generated_work[1];
                    generated_new[1] += encoding.generated_work[2];
                    for (sum, value) in native_work.iter_mut().zip(encoding.native_work) {
                        *sum += value;
                    }
                    for (sum, value) in draw_commands_removed
                        .iter_mut()
                        .zip(encoding.draw_commands_removed)
                    {
                        *sum += value;
                    }
                }
                for (sum, value) in rendering.iter_mut().zip(encoding.rendering_work) {
                    *sum += value;
                }
                for (sum, value) in cuts.iter_mut().zip(encoding.rendering_cuts) {
                    *sum += value;
                }
                for (sum, value) in dependencies.iter_mut().zip(encoding.dependency_work) {
                    *sum += value;
                }
                for (sum, value) in copies.iter_mut().zip(encoding.copy_work) {
                    *sum += value;
                }
                for (at, value) in encoding.report_work.into_iter().enumerate() {
                    if at == 4 {
                        reports[at] = reports[at].max(value);
                    } else {
                        reports[at] += value;
                    }
                }
                for (at, value) in encoding.query_work.into_iter().enumerate() {
                    if at == 4 {
                        query[at] = query[at].max(value);
                    } else {
                        query[at] += value;
                    }
                }
            }
            let [pipeline, viewport, scissor, vertex_input, vertex, index] = draw_commands_removed;
            platform::frame_trace::event(
                "nvn_ordered_batch",
                format_args!(
                    "batch={} logical={} physical={physical} linked={} reused={} recorded={} fused_members={} first_use={first_use} repeat_use={} shader_read_acquires_removed={read_acquires_removed} shader_read_releases={image_releases} source_linkable={} source_preencoded={} timestamp_sources={} scene_sources={} window_sources={} oversize_sources={} linked_preencoded={} grouped_recordings={} max_group_members={} fused_timestamp_sources={} record_wall_ns={} render_scopes={} render_continued={} image_scoped_acquires={} attachment_acquires_removed={} rate_conversions={} rate_reused={} color_store_none={} depth_store_none={} stencil_store_none={} cut_target={} cut_image={} cut_buffer={} cut_query_output={} cut_command={} cut_finish={} cut_store_policy={} sample_reports={} timestamp_outputs={} sample_resets={} query_flushes={} max_pending_outputs={} report_chunks={} report_query_copies={} report_query_values={} report_table_bytes={} max_report_steps={} report_chunk_splits={} report_reduction_splits={} guest_barriers={} primitive_barriers={} fragment_barriers={} indirect_barriers={} cache_barriers={} deferred_barriers={} dependency_barriers={} barrier_scope_ends={} unknown_barriers={} tiled_actions={} tiled_flushes={} barrier_readonly_crossings={} copy_guest={} copy_uniform={} copy_operand={} copy_upload={} copy_helper={} pipeline_removed={pipeline} viewport_removed={viewport} scissor_removed={scissor} vertex_input_removed={vertex_input} vertex_bind_removed={vertex} index_bind_removed={index} generated_candidates={} generated_regions={} generated_draws={} generated_argument_bytes={} generated_unsupported={} generated_fixed_state_cuts={} generated_query_owner_cuts={} generated_dependency_cuts={} generated_singletons={} generated_record_leases={} generated_new_regions={} generated_new_draws={} generated_unsupported_args={} generated_dynamic_stride={} generated_vertex_bounds={} generated_index_bounds={} generated_duplicate_binding={} generated_resident_heap={} generated_push_bounds={} generated_native_recorded={} generated_native_reused={} generated_native_mixed={} generated_native_sampled={} generated_native_observed={} generated_native_no_region={} generated_native_identity={} generated_native_mismatch={} generated_native_sample_regions={} generated_native_predicate_copies={}",
                    receipt.value(),
                    self.logical,
                    self.stats.linked,
                    self.stats.reused,
                    self.stats.recorded,
                    self.stats.fused,
                    physical - first_use,
                    self.stats.source_linkable,
                    self.stats.source_preencoded,
                    self.stats.timestamp_sources,
                    self.stats.scene_sources,
                    self.stats.window_sources,
                    self.stats.oversize_sources,
                    self.stats.linked_preencoded,
                    self.stats.grouped_recordings,
                    self.stats.max_group_members,
                    self.stats.fused_timestamp_sources,
                    self.stats.record_wall_ns,
                    rendering[0],
                    rendering[1],
                    rendering[2],
                    rendering[3],
                    rendering[4],
                    rendering[5],
                    rendering[6],
                    rendering[7],
                    rendering[8],
                    cuts[0],
                    cuts[1],
                    cuts[2],
                    cuts[3],
                    cuts[4],
                    cuts[5],
                    cuts[6],
                    query[0],
                    query[1],
                    query[2],
                    query[3],
                    query[4],
                    reports[0],
                    reports[1],
                    reports[2],
                    reports[3],
                    reports[4],
                    reports[5],
                    reports[6],
                    dependencies[0],
                    dependencies[1],
                    dependencies[2],
                    dependencies[3],
                    dependencies[4],
                    dependencies[5],
                    dependencies[6],
                    dependencies[7],
                    dependencies[8],
                    dependencies[9],
                    dependencies[10],
                    dependencies[11],
                    copies[0],
                    copies[1],
                    copies[2],
                    copies[3],
                    copies[4],
                    generated[0],
                    generated[1],
                    generated[2],
                    generated[3],
                    generated[4],
                    generated[5],
                    generated[6],
                    generated[7],
                    generated[8],
                    generated[9],
                    generated_new[0],
                    generated_new[1],
                    generated_refusals[0],
                    generated_refusals[1],
                    generated_refusals[2],
                    generated_refusals[3],
                    generated_refusals[4],
                    generated_refusals[5],
                    generated_refusals[6],
                    native_work[0],
                    native_work[1],
                    native_work[2],
                    native_work[3],
                    native_work[4],
                    native_work[5],
                    native_work[6],
                    native_work[7],
                    native_work[8],
                    native_work[9],
                ),
            );
        }
    }

    pub fn submit(&self, device: &mut Device) -> Result<Submission, Error> {
        let receipt = device.submit(&self.programs)?;
        self.accepted(&receipt);
        Ok(receipt)
    }

    pub fn submit_seeded(
        &self,
        device: &mut Device,
        seed: Option<Program>,
    ) -> Result<Submission, Error> {
        let receipt = if let Some(seed) = seed {
            let mut seeded = Vec::with_capacity(self.programs.len() + 1);
            seeded.push(seed);
            seeded.extend_from_slice(&self.programs);
            device.submit(&seeded)?
        } else {
            device.submit(&self.programs)?
        };
        self.accepted(&receipt);
        Ok(receipt)
    }
}
