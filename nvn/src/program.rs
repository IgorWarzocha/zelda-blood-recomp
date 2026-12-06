mod accesses;
mod cpu_projection;
pub use accesses::PhysicalAccesses;
pub use cpu_projection::{CpuInputs, CpuRange};
mod buffers;
mod build;
mod compare_batch;
mod dependencies;
mod encode;
mod encodings;
mod execution_bytes;
mod fusion;
mod images;
mod observation;
mod ordered;
mod outputs;
pub(crate) mod pass_timing;
mod predicate;
mod preparation;
mod raw {
    //! Byte value producers from the exact sealed Vulkan operation. Unknown
    //! stores deliberately have no value receipt.
    use super::Program;
    use crate::{allocation::Span, commands::Op, upload_arena::UploadWitness};
    use std::ops::Range;

    pub enum RawProducer {
        Event {
            dst: Range<u64>,
            add: bool,
            value: u32,
        },
        Fill {
            dst: Range<u64>,
            word: u32,
        },
        Copy {
            dst: Range<u64>,
            src: Range<u64>,
            upload: Option<UploadWitness>,
        },
    }

    impl RawProducer {
        pub fn destination(&self) -> &Range<u64> {
            match self {
                Self::Fill { dst, .. } | Self::Copy { dst, .. } | Self::Event { dst, .. } => dst,
            }
        }
    }

    impl Program {
        /// Event signals originate in a dedicated one-op source. Its linked
        /// aliases precede the signal; unrelated sources cannot fuse into it.
        pub(crate) fn event_signal_address(&self) -> Option<u64> {
            if self.0.source.ops.len() != 1 || !self.0.tail.is_empty() || self.0.gate.is_some() {
                return None;
            }
            let Op::EventSignal(signal) = self.0.source.ops.first()? else {
                return None;
            };
            Some(signal.destination.buffer.address + signal.destination.offset)
        }

        pub fn raw_producer(&self, index: usize) -> Option<RawProducer> {
            let range = |span: &Span| {
                let lo = span.buffer.address + span.offset;
                lo..lo + span.len
            };
            let op = self.0.source.ops.get(index)?;
            if self.0.gate.is_some() && crate::predicate::transfer::is_action(op) {
                // A skipped write preserves its old bytes. Publication must
                // invalidate known values, never claim the prospective copy/fill
                // result without observing the original device condition.
                return None;
            }
            match op {
                Op::EventSignal(signal) => Some(RawProducer::Event {
                    dst: range(&signal.destination),
                    add: signal.add,
                    value: signal.value,
                }),
                Op::Fill { dst, word } => Some(RawProducer::Fill {
                    dst: range(dst),
                    word: *word,
                }),
                Op::Copy { src, dst, .. } => Some(RawProducer::Copy {
                    dst: range(dst),
                    src: range(src),
                    upload: UploadWitness::transfer(src),
                }),
                _ => None,
            }
        }
    }
}
mod rendering;
pub(crate) mod shader_data;
mod source;
pub(crate) mod storage;
mod stream;
pub(crate) mod tapes;
mod timestamps;
use crate::surface::Surface;
use crate::{
    Error,
    commands::{Op, Recording},
    context::Context,
    map::Maps,
};
use ash::vk;
pub use fusion::{BatchRecording, LinkedBatch, OrderedBatch};
pub(crate) use observation::{PointSupport, observation_supported, visit_buffers};
pub use ordered::{AccessPoint, AliasTransfer, LaunchMaterials, PhysicalAccess};
pub(crate) use ordered::{Positioned, note};
pub use predicate::{PredicateMetadata, PredicatePreparation, PredicateSource};
pub use preparation::{PreparedMetadata, RecordingPool};
pub use raw::RawProducer;
use source::Source;
use std::{
    ops::Deref,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use stream::Stream;

#[derive(Clone)]
pub struct Program(pub(crate) Arc<Compiled>);
/// Heavy current-source owners can be reclaimed later, but cannot be submitted again.
pub(crate) struct RetiredProgram {
    _program: Program,
}

impl Program {
    /// Called only after the accepted physical receipt has completed. Shared
    /// logical Programs keep their executable; an exclusive owner cannot escape
    /// the opaque retired wrapper and may return its private tape immediately.
    pub(crate) fn retire_physical(
        mut self,
        receipt: (u64, u64),
        completed: u64,
        returns: &mut tapes::Returns,
    ) -> RetiredProgram {
        if let Product::Ready(encoding) = &self.0.product
            && let Some(captures) = &encoding.execution_bytes
        {
            captures.retire(receipt);
        }
        if let Some(compiled) = Arc::get_mut(&mut self.0) {
            if let Product::Ready(encoding) = &mut compiled.product {
                for tape in &mut encoding._tapes {
                    returns.collect(tape);
                }
            }
        } else if let Product::Ready(encoding) = &self.0.product {
            // A shared/cached program will not drop here; host-reset its
            // retired query slots so any later replay sees clean slots.
            encoding.retire_host_reset_queries(completed);
        }
        RetiredProgram { _program: self }
    }

    pub fn mapping_witnesses(&self) -> impl Iterator<Item = crate::MapWitness> + '_ {
        self.0.streams().flat_map(|stream| {
            stream
                .source
                .mappings
                .iter()
                .cloned()
                .map(crate::MapWitness)
                .chain(
                    stream
                        .predicate_reads()
                        .flat_map(crate::PhysicalSlice::mapping_witnesses),
                )
        })
    }

    pub(crate) fn timestamp_destinations(&self) -> impl Iterator<Item = &crate::allocation::Span> {
        self.0.streams().flat_map(|stream| {
            let source = stream.source;
            source
                .metadata()
                .publication
                .timestamps
                .iter()
                .map(move |&at| {
                    let Op::Timestamp(report) = &source.ops[at] else {
                        unreachable!("sealed timestamp destination")
                    };
                    &report.dst
                })
        })
    }

    pub fn writes_raw(&self, start: u64, end: u64) -> bool {
        self.0
            .source
            .metadata()
            .publication
            .raw_writers
            .overlaps(start, end)
    }

    /// The sealed source's exact, coalesced may-write footprint.
    pub fn raw_write_ranges(&self) -> impl Iterator<Item = std::ops::Range<u64>> + '_ {
        self.0.source.metadata().publication.raw_writers.ranges()
    }

    /// The sealed source's exact, coalesced may-write footprint, or `None` if
    /// the source has not finished sealing yet.
    pub fn raw_write_ranges_if_sealed(
        &self,
    ) -> Option<impl Iterator<Item = std::ops::Range<u64>> + '_> {
        self.0
            .source
            .sealed_metadata()
            .map(|meta| meta.publication.raw_writers.ranges())
    }

    pub(crate) fn imported_readonly_storage(
        &self,
    ) -> impl Iterator<Item = &crate::PhysicalSlice> + '_ {
        self.0
            .ops()
            .filter_map(|op| match op {
                Op::Launch(launch) => Some(launch.imported_readonly_storage()),
                _ => None,
            })
            .flatten()
    }

    pub fn refers_to(&self, query: &impl crate::ResourceQuery) -> bool {
        self.0.streams().any(|stream| {
            stream.source.refers_to(query)
                || stream
                    .predicate_reads()
                    .any(|slice| slice.referred_by(query))
        })
    }

    /// Like `refers_to`, but excludes unproven bindless ordered-slot alternatives
    /// in descriptor materials so unrelated new draws do not spuriously fault
    /// against closing pools before late selection.
    pub fn refers_to_mandatory(&self, query: &impl crate::ResourceQuery) -> bool {
        self.0.streams().any(|stream| {
            stream.source.refers_to_mandatory(query)
                || stream
                    .predicate_reads()
                    .any(|slice| slice.referred_by(query))
        })
    }

    /// Explain an already rejected lifetime query from current source owners.
    pub fn resource_match(
        &self,
        query: &impl crate::ResourceQuery,
    ) -> Option<crate::ResourceMatch> {
        self.0.streams().enumerate().find_map(|(source, stream)| {
            let matched = stream.source.resource_match(query).or_else(|| {
                stream
                    .predicate_reads()
                    .any(|slice| slice.referred_by(query))
                    .then(|| {
                        crate::ResourceMatch::at(
                            "predicate_operand",
                            None,
                            None,
                            &stream.source.ops,
                        )
                    })
            });
            matched.map(|mut matched| {
                matched.source = source;
                matched
            })
        })
    }

    pub(crate) fn stamp_surface_writers(&self, value: u64) {
        for stream in self.0.streams() {
            for access in &stream.source.metadata().publication.writes {
                access.surface.0.writer.fetch_max(value, Ordering::AcqRel);
            }
        }
        if let Ok(encoding) = self.0.encoding() {
            for target in &encoding.writes {
                target.0.writer.fetch_max(value, Ordering::AcqRel);
            }
        }
    }

    pub(crate) fn has_scene_ops(&self) -> bool {
        self.0.streams().any(|s| s.source.metadata().has_scene)
    }

    pub fn texture_writes(&self) -> &[crate::TextureAccess] {
        &self.0.source.metadata().publication.writes
    }
    pub fn texture_surfaces(&self) -> impl Iterator<Item = &Surface> {
        let publication = &self.0.source.metadata().publication;
        publication
            .local
            .iter()
            .chain(publication.materials.iter().flat_map(|m| m.iter()))
    }
    /// Candidate inventory for pre-cut guarded input imports. Residency
    /// dependencies for ordered slots come from the linked material, not here.
    pub fn texture_import_candidates(&self) -> impl Iterator<Item = &Surface> {
        let publication = &self.0.source.metadata().publication;
        publication
            .local
            .iter()
            .chain(publication.import_materials.iter().flat_map(|m| m.iter()))
    }
    pub fn access_points(&self) -> &[AccessPoint] {
        &self.0.source.metadata().points
    }
    /// Retaining the weak owner prevents identity reuse without retaining the GPU resources.
    pub fn lifetime_key(&self) -> (u64, std::sync::Weak<dyn Send + Sync>) {
        let owner = self.0.gate_original.as_ref().unwrap_or(self);
        (
            Arc::as_ptr(&owner.0) as usize as u64,
            Arc::downgrade(&owner.0) as std::sync::Weak<dyn Send + Sync>,
        )
    }
    pub fn buffer_writer_count(&self) -> usize {
        self.0.source.metadata().buffer_writers
    }
    pub fn native_commands(&self) -> usize {
        self.0.source.ops.len()
    }

    pub fn needs_linking(&self) -> bool {
        matches!(self.0.product, Product::Linking(_))
    }

    pub fn has_ordered_launches(&self) -> bool {
        self.0
            .source
            .sealed_metadata()
            .map_or(true, |meta| !meta.late_launches.is_empty())
    }

    pub fn bound_launch_count(&self) -> usize {
        if self.0.owns_predicate_selection() {
            self.0._launches.len()
        } else {
            0
        }
    }

    pub fn predicate_read_ranges(&self) -> impl Iterator<Item = std::ops::Range<u64>> + '_ {
        self.0
            .gate
            .reads()
            .map(|slice| slice.address()..slice.address() + slice.size())
    }

    pub(crate) fn submission_diagnostics(&self, out: &mut Vec<crate::predicate::diagnostic::Item>) {
        use crate::predicate::diagnostic::Item;
        for op in self.0.ops() {
            if let Op::Compare(comparison) = op
                && let Some(snapshot) = &comparison.diagnostic
            {
                out.push(Item::Predicate(snapshot.clone()));
            }
        }
    }

    /// Opted-in original shader identities retained by these sealed launches.
    /// An empty result is unavailable attribution, not an empty guest program.
    pub fn diagnostic_sources(&self) -> Vec<[u8; 32]> {
        let mut keys = Vec::new();
        for op in &self.0.source.ops {
            if let Op::Launch(launch) = op {
                for key in launch.diagnostic_sources() {
                    if !keys.contains(key) {
                        keys.push(*key);
                    }
                }
            }
        }
        keys
    }

    pub fn diagnostic_sources_at(&self, operation: usize) -> &[[u8; 32]] {
        match self.0.source.ops.get(operation) {
            Some(Op::Launch(launch)) => launch.diagnostic_sources(),
            _ => &[],
        }
    }

    pub fn predicates_image_writes(&self) -> bool {
        self.0.gate.is_some()
    }
    pub fn op_is_predicated(&self, op_index: usize) -> bool {
        self.0.gate.is_predicated(op_index)
    }
    pub fn op_is_skipped(&self, op_index: usize) -> bool {
        self.0.gate.is_skipped(op_index)
    }

    pub(crate) fn append_compute_trace(&self, desc: &mut String) {
        use std::fmt::Write as _;
        let sources = std::iter::once(&self.0.source).chain(self.0.tail.iter().map(|f| &f.source));
        for src in sources {
            for op in &src.ops {
                if let crate::commands::Op::Launch(launch) = op
                    && let Some((fp, groups)) = launch.compute_trace_info()
                {
                    if !desc.is_empty() {
                        desc.push(',');
                    }
                    if let Some(fp) = fp {
                        for b in &fp[..8] {
                            let _ = write!(desc, "{b:02x}");
                        }
                    } else {
                        desc.push_str("none");
                    }
                    match groups {
                        Some([x, y, z]) => {
                            let _ = write!(desc, "({x}x{y}x{z})");
                        }
                        None => desc.push_str("(ind)"),
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum RecordingMode {
    Immediate,
    Ordered,
}

/// A pre-bound gate and its physical recordings keep the same native ops.
enum LaunchOps {
    Ordered(Vec<Op>),
    Gate(Arc<[Op]>),
}

impl Default for LaunchOps {
    fn default() -> Self {
        Self::Ordered(Vec::new())
    }
}

impl LaunchOps {
    fn gate(ops: Vec<Op>) -> Self {
        if ops.is_empty() {
            Self::default()
        } else {
            Self::Gate(ops.into())
        }
    }

    fn lend_gate(&self) -> Result<Self, Error> {
        match self {
            Self::Gate(ops) => Ok(Self::Gate(ops.clone())),
            Self::Ordered(ops) if ops.is_empty() => Ok(Self::default()),
            _ => Err(Error::Invalid("conditional launch owner")),
        }
    }

    fn owned_bytes(&self) -> usize {
        match self {
            Self::Ordered(ops) => ops.capacity() * std::mem::size_of::<Op>(),
            Self::Gate(_) => 0,
        }
    }
}

impl Deref for LaunchOps {
    type Target = [Op];

    fn deref(&self) -> &[Op] {
        match self {
            Self::Ordered(ops) => ops,
            Self::Gate(ops) => ops,
        }
    }
}

pub(crate) struct Compiled {
    source: Arc<Source>,
    _bridges: Vec<(usize, Vec<Op>)>,
    _launches: LaunchOps,
    _report_cuts: Box<[observation::ReportSelection]>,
    gate: crate::predicate::Gates,
    gate_original: Option<Program>,
    tail: Box<[fusion::Fragment]>,
    product: Product,
    pub ctx: Arc<Context>,
    checked: AtomicU64,
    observation: std::sync::OnceLock<observation::Effects>,
}

enum Product {
    Ready(Encoding),
    // A gated invocation cannot reuse a source-only material selection.
    Linking(Option<Box<encodings::Encodings>>),
    Recording(preparation::Completion),
}

/// Compact summary of recorded work counters retained on `Encoding` for
/// `nvn_recorded_work` causal tracing (zero overhead when tracing is inactive).
#[derive(Clone, Copy, Default)]
pub(crate) struct WorkSummary {
    pub rendering_instances: u64,
    pub rendering_continued: u64,
    pub rendering_cuts: u64,
    pub cut_target: u64,
    pub cut_image_dep: u64,
    pub cut_buffer_dep: u64,
    pub cut_query: u64,
    pub cut_command: u64,
    pub cut_finish: u64,
    pub sample_queries: u64,
    pub query_flushes: u64,
    pub sample_reports: u64,
    pub timestamps: u64,
    pub sample_resets: u64,
    pub report_dispatches: u64,
    pub wait_copies: u64,
    pub query_values: u64,
    pub entry_barriers: u64,
    pub buffer_barriers: u64,
    pub dep_barriers: u64,
    pub image_releases: u64,
    pub native_cold: u64,
    pub native_reused: u64,
    pub cmd_cuts: [u64; 10],
    pub query_causes: [u64; 9],
    pub dep_detail: [u64; 12],
    pub sample_policies: [u64; 3],
    pub op_work: [u64; 7],
}

impl WorkSummary {
    fn from_recorded(r: &stream::Recorded) -> Self {
        let mut cmd_cuts = [0u64; 10];
        cmd_cuts.copy_from_slice(&r.rendering_cuts[7..17]);
        let mut query_causes = [0u64; 9];
        query_causes.copy_from_slice(&r.query_work[5..14]);
        Self {
            rendering_instances: r.rendering_work[0],
            rendering_continued: r.rendering_work[1],
            rendering_cuts: r.rendering_cuts[..7].iter().sum(),
            cut_target: r.rendering_cuts[0],
            cut_image_dep: r.rendering_cuts[1],
            cut_buffer_dep: r.rendering_cuts[2],
            cut_query: r.rendering_cuts[3],
            cut_command: r.rendering_cuts[4],
            cut_finish: r.rendering_cuts[5],
            sample_queries: r.samples.slots.len() as u64,
            query_flushes: r.query_work[3],
            sample_reports: r.query_work[0],
            timestamps: r.query_work[1],
            sample_resets: r.query_work[2],
            report_dispatches: r.report_work[0],
            wait_copies: r.report_work[1],
            query_values: r.report_work[2],
            entry_barriers: r.buffer_work[0],
            buffer_barriers: r.buffer_work[1],
            dep_barriers: r.dependency_work[6],
            image_releases: r.reader_releases,
            native_cold: r.native_work[0],
            native_reused: r.native_work[1],
            cmd_cuts,
            query_causes,
            dep_detail: r.dependency_work,
            sample_policies: r.sample_policy_work,
            op_work: r.op_work,
        }
    }

    pub(crate) fn add(&mut self, other: &Self) {
        self.rendering_instances += other.rendering_instances;
        self.rendering_continued += other.rendering_continued;
        self.rendering_cuts += other.rendering_cuts;
        self.cut_target += other.cut_target;
        self.cut_image_dep += other.cut_image_dep;
        self.cut_buffer_dep += other.cut_buffer_dep;
        self.cut_query += other.cut_query;
        self.cut_command += other.cut_command;
        self.cut_finish += other.cut_finish;
        self.sample_queries += other.sample_queries;
        self.query_flushes += other.query_flushes;
        self.sample_reports += other.sample_reports;
        self.timestamps += other.timestamps;
        self.sample_resets += other.sample_resets;
        self.report_dispatches += other.report_dispatches;
        self.wait_copies += other.wait_copies;
        self.query_values += other.query_values;
        self.entry_barriers += other.entry_barriers;
        self.buffer_barriers += other.buffer_barriers;
        self.dep_barriers += other.dep_barriers;
        self.image_releases += other.image_releases;
        self.native_cold += other.native_cold;
        self.native_reused += other.native_reused;
        for (a, b) in self.cmd_cuts.iter_mut().zip(other.cmd_cuts) {
            *a += b;
        }
        for (a, b) in self.query_causes.iter_mut().zip(other.query_causes) {
            *a += b;
        }
        for (a, b) in self.dep_detail.iter_mut().zip(other.dep_detail) {
            *a += b;
        }
        for (a, b) in self.sample_policies.iter_mut().zip(other.sample_policies) {
            *a += b;
        }
        for (a, b) in self.op_work.iter_mut().zip(other.op_work) {
            *a += b;
        }
    }
}

pub(crate) struct Encoding {
    pub(crate) samples: Arc<crate::samples::Effects>,
    pub(crate) pass_timing: Option<Arc<pass_timing::PassTimings>>,
    _tapes: Vec<tapes::Lease>,
    last_generated_use: AtomicU64,
    has_host_reset_queries: bool,
    last_query_use: AtomicU64,
    queries_dirty: AtomicBool,
    _reports: Vec<outputs::ReportBatch>,
    deferred_outputs: std::sync::Mutex<Option<outputs::Deferred>>,
    pub(crate) execution_bytes: Option<execution_bytes::Captures>,
    pub(crate) report_cuts: Vec<observation::ReportCut>,
    pub has_shaders: bool,
    scene: Vec<Arc<crate::scene::SceneOp>>,
    timestamps: timestamps::Batches,
    slots: Vec<storage::Slot>,
    commands: Vec<vk::CommandBuffer>,
    generated_commands: Vec<vk::CommandBuffer>,
    writes: Vec<Surface>,
    pub(crate) seed_images: Vec<Surface>,
    pub(crate) work: WorkSummary,
}
impl Drop for Compiled {
    fn drop(&mut self) {
        if let Product::Ready(encoding) = &mut self.product {
            // Return native structure before destroying the current source graph.
            encoding._tapes.clear();
            for slot in encoding.slots.drain(..) {
                self.ctx.retire_program_storage(slot);
            }
        }
    }
}
impl Encoding {
    pub(super) fn has_deferred_outputs(&self) -> bool {
        self.deferred_outputs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    pub(super) fn take_deferred_outputs(&self) -> Option<outputs::Deferred> {
        self.deferred_outputs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    pub(crate) fn commands(&self) -> impl Iterator<Item = vk::CommandBuffer> + '_ {
        self.commands.iter().copied()
    }

    pub(crate) fn command_count(&self) -> usize {
        self.commands.len()
    }

    pub(crate) fn generated_commands(&self) -> impl Iterator<Item = vk::CommandBuffer> + '_ {
        self.generated_commands.iter().copied()
    }

    pub fn has_timestamps(&self) -> bool {
        !self.timestamps.is_empty()
    }

    pub(crate) fn generated_use(&self) -> Option<u64> {
        (!self.generated_commands.is_empty())
            .then(|| self.last_generated_use.load(Ordering::Acquire))
    }

    pub(crate) fn pending_host_query_reset(&self) -> Option<u64> {
        (self.has_host_reset_queries && self.queries_dirty.load(Ordering::Acquire))
            .then(|| self.last_query_use.load(Ordering::Acquire))
    }

    pub(crate) fn pending_pass_timing_use(&self) -> Option<u64> {
        self.pass_timing
            .as_ref()
            .map(|pt| pt.last_use())
            .filter(|&v| v != 0)
    }

    pub(crate) fn retire_host_reset_queries(&self, completed: u64) {
        if !self.has_host_reset_queries || !self.queries_dirty.load(Ordering::Acquire) {
            return;
        }
        if self.last_query_use.load(Ordering::Acquire) <= completed
            && self.queries_dirty.swap(false, Ordering::AcqRel)
        {
            self.samples.host_reset_consumed();
            self.timestamps.host_reset();
        }
    }

    pub fn has_scene(&self) -> bool {
        !self.scene.is_empty()
    }

    pub fn claim_scene(&self) -> Result<(), Error> {
        for scene in &self.scene {
            scene.claim()?;
        }
        Ok(())
    }

    pub fn accepted(&self, receipt: &crate::Submission, index: usize) {
        let value = receipt.value();
        if let Some(captures) = &self.execution_bytes {
            captures.accept(value, index);
        }
        if !self.generated_commands.is_empty() {
            self.last_generated_use.store(value, Ordering::Release);
        }
        if self.has_host_reset_queries {
            self.last_query_use.store(value, Ordering::Release);
            self.queries_dirty.store(true, Ordering::Release);
        }
        if let Some(pt) = &self.pass_timing {
            pt.mark_submitted(value);
        }
        for scene in &self.scene {
            scene.accepted(receipt);
        }
        for target in &self.writes {
            target.0.writer.fetch_max(value, Ordering::AcqRel);
        }
    }
}

impl Compiled {
    fn is_gated(&self) -> bool {
        self.gate_original.is_some() || self.gate.is_some()
    }

    fn owns_predicate_selection(&self) -> bool {
        !self._launches.is_empty() && self.is_gated()
    }

    pub fn uploads_ready(&self) -> Result<bool, Error> {
        if !self.source.uploads_ready()? {
            return Ok(false);
        }
        for fragment in &self.tail {
            if !fragment.source.uploads_ready()? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn encoding(&self) -> Result<&Encoding, Error> {
        match &self.product {
            Product::Ready(encoding) => Ok(encoding),
            Product::Linking(_) => Err(Error::Invalid("native program has not been linked")),
            Product::Recording(_) => {
                Err(Error::Invalid("native program has not finished recording"))
            }
        }
    }

    pub fn validate(&self, maps: &Maps) -> Result<(), Error> {
        let revision = maps.revision();
        if self.checked.load(Ordering::Relaxed) != revision {
            if self.streams().any(|stream| {
                stream.source.mappings.iter().any(|m| !maps.current(m))
                    || stream
                        .predicate_reads()
                        .any(|slice| !slice.mappings_current())
            }) {
                return Err(Error::StaleMapping);
            }
            self.checked.store(revision, Ordering::Relaxed);
        }
        Ok(())
    }
    fn streams(&self) -> impl Iterator<Item = Stream<'_>> + Clone {
        std::iter::once(Stream {
            source: &self.source,
            bridges: &self._bridges,
            launches: &self._launches,
            gate: &self.gate,
            report_cuts: &self._report_cuts,
        })
        .chain(self.tail.iter().map(|fragment| fragment.stream()))
    }

    pub(crate) fn ops(&self) -> impl Iterator<Item = &Op> {
        self.streams().flat_map(Stream::ops)
    }

    pub(super) fn observes_deferred(&self, writes: &outputs::Writes) -> bool {
        let Ok(encoding) = self.encoding() else {
            return true;
        };
        if !encoding.report_cuts.is_empty()
            || encoding.has_scene()
            || encoding.generated_use().is_some()
            || encoding.work.query_flushes != 0
            || !encoding.samples.has_no_trailing()
        {
            return true;
        }
        for entry in self.streams().flat_map(Stream::positioned) {
            if entry
                .gate
                .and_then(|gate| gate.read_for(entry.op))
                .is_some_and(|read| writes.overlaps(&read.span))
            {
                return true;
            }
            match entry.op {
                Op::Timestamp(_)
                | Op::SampleReport(..)
                | Op::SampleBoundary(..)
                | Op::Clear(_)
                | Op::ColorMask(_)
                | Op::StencilMask(_)
                | Op::ClearTexture(_)
                | Op::CopyImage(_)
                | Op::InitializeImage(_) => {}
                Op::Barrier(barrier) => {
                    if barrier.global_scope() {
                        return true;
                    }
                }
                Op::HostRaw(_)
                | Op::HostRead(_)
                | Op::EventSignal(_)
                | Op::SampleReduce(_)
                | Op::Scene(_) => return true,
                Op::Launch(launch) if launch.draw().is_some() => {
                    if launch
                        .try_visit_buffer_uses(|u| {
                            if writes.overlaps(u.span) {
                                std::ops::ControlFlow::Break(())
                            } else {
                                std::ops::ControlFlow::Continue(())
                            }
                        })
                        .is_break()
                    {
                        return true;
                    }
                }
                other => {
                    if writes.touches(other) {
                        return true;
                    }
                }
            }
        }
        false
    }
}
