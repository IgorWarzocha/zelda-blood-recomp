//! Weak nomination shares source programs without extending procedure or resource lifetime.
use super::*;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

#[derive(Default)]
pub(super) struct Counts {
    template_requests: AtomicU64,
    template_builds: AtomicU64,
    template_lends: AtomicU64,
    source_program_builds: AtomicU64,
    source_program_lends: AtomicU64,
    pub invocation_captures: AtomicU64,
    pub bound_loans: AtomicU64,
    pub geometry_loans: AtomicU64,
    pub indexed_packets: AtomicU64,
    pub indexed_material_lends: AtomicU64,
    pub sparse_banks: AtomicU64,
    pub sparse_dense_bytes: AtomicU64,
    pub sparse_words: AtomicU64,
    pub packet_lends: AtomicU64,
    pub packet_builds: AtomicU64,
    pub packet_rebuilds: [AtomicU64; 12],
    pub site_builds: AtomicU64,
    pub site_lends: AtomicU64,
    pub site_returns: AtomicU64,
    pub site_interface_lends: AtomicU64,
    pub site_evictions: AtomicU64,
    pub executable_hits: AtomicU64,
    pub executable_builds: AtomicU64,
    pub executable_owner_hits: AtomicU64,
    pub executable_type_checks: AtomicU64,
    program_live_bytes: AtomicUsize,
    program_peak_bytes: AtomicUsize,
}

pub(super) struct Charge {
    bytes: usize,
    counts: Arc<Counts>,
}
impl Drop for Charge {
    fn drop(&mut self) {
        self.counts
            .program_live_bytes
            .fetch_sub(self.bytes, Relaxed);
    }
}

struct Source {
    _owner: Weak<n::Source>,
    program: Weak<program::Program>,
    templates: Vec<Weak<StageTemplate>>,
}
#[derive(Default)]
pub(in crate::graphics::guest_shaders::stages) struct Registry {
    sources: HashMap<usize, Source>,
    inserted: usize,
    counts: Arc<Counts>,
}

impl Registry {
    pub(super) fn get(
        &mut self,
        source: Arc<n::Source>,
        graphics: Option<Arc<GraphicsInterface>>,
        scalars: &mut scalars::Programs,
    ) -> Result<Arc<StageTemplate>, BootFault> {
        self.counts.template_requests.fetch_add(1, Relaxed);
        let stage = source.info().map_err(fault)?.stage;
        let key = Arc::as_ptr(&source) as usize;
        self.inserted += 1;
        if self.inserted >= 64 {
            self.sources
                .retain(|_, source| source._owner.strong_count() != 0);
            self.inserted = 0;
        }
        let slot = self.sources.entry(key).or_insert_with(|| Source {
            _owner: Arc::downgrade(&source),
            program: Weak::new(),
            templates: Vec::new(),
        });
        slot.templates
            .retain(|template| template.strong_count() != 0);
        for template in slot.templates.iter().filter_map(Weak::upgrade) {
            let same = match (&template.graphics, &graphics) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.same_stage(b, stage),
                _ => false,
            };
            if same {
                self.counts.template_lends.fetch_add(1, Relaxed);
                return Ok(template);
            }
        }
        let program = if let Some(program) = slot.program.upgrade() {
            self.counts.source_program_lends.fetch_add(1, Relaxed);
            program
        } else {
            let analysis = source.prepared_analysis().map_err(fault)?;
            let scalar = scalars.get(&source, &analysis);
            let mut product = program::Program::new(&source, analysis, scalar)?;
            let bytes = product.retained_bytes();
            let live = self.counts.program_live_bytes.fetch_add(bytes, Relaxed) + bytes;
            self.counts.program_peak_bytes.fetch_max(live, Relaxed);
            product.charge = Some(Charge {
                bytes,
                counts: self.counts.clone(),
            });
            let product = Arc::new(product);
            slot.program = Arc::downgrade(&product);
            self.counts.source_program_builds.fetch_add(1, Relaxed);
            product
        };
        let template = Arc::new(StageTemplate {
            source,
            graphics,
            program,
            executables: Default::default(),
            counts: self.counts.clone(),
        });
        slot.templates.push(Arc::downgrade(&template));
        self.counts.template_builds.fetch_add(1, Relaxed);
        Ok(template)
    }

    pub(in crate::graphics::guest_shaders::stages) fn report(&self, previous_requests: u64) {
        let c = &self.counts;
        platform::frame_trace::event(
            "nvn_global_window_loans",
            format_args!(
                "invocations={} bound_loans={} geometry_loans={}",
                c.invocation_captures.load(Relaxed),
                c.bound_loans.load(Relaxed),
                c.geometry_loans.load(Relaxed),
            ),
        );
        platform::frame_trace::event(
            "nvn_stage_template",
            format_args!(
                "previous_requests={previous_requests} template_requests={} template_builds={} template_lends={} source_program_builds={} source_program_lends={} invocation_captures={} executable_hits={} executable_builds={} executable_owner_hits={} executable_type_checks={} program_live_bytes={} program_peak_bytes={} indexed_packets={} indexed_material_lends={} sparse_banks={} sparse_dense_bytes={} sparse_words={} packet_lends={} packet_builds={} packet_miss_empty={} packet_miss_mutable={} packet_miss_unretained={} packet_miss_code={} packet_miss_layout={} packet_miss_material={} packet_miss_roots={} packet_miss_driver={} packet_miss_banks={} packet_miss_windows={} packet_miss_hints={} packet_miss_mapping={} site_builds={} site_lends={} site_returns={} site_interface_lends={} site_evictions={}",
                c.template_requests.load(Relaxed),
                c.template_builds.load(Relaxed),
                c.template_lends.load(Relaxed),
                c.source_program_builds.load(Relaxed),
                c.source_program_lends.load(Relaxed),
                c.invocation_captures.load(Relaxed),
                c.executable_hits.load(Relaxed),
                c.executable_builds.load(Relaxed),
                c.executable_owner_hits.load(Relaxed),
                c.executable_type_checks.load(Relaxed),
                c.program_live_bytes.load(Relaxed),
                c.program_peak_bytes.load(Relaxed),
                c.indexed_packets.load(Relaxed),
                c.indexed_material_lends.load(Relaxed),
                c.sparse_banks.load(Relaxed),
                c.sparse_dense_bytes.load(Relaxed),
                c.sparse_words.load(Relaxed),
                c.packet_lends.load(Relaxed),
                c.packet_builds.load(Relaxed),
                c.packet_rebuilds[0].load(Relaxed),
                c.packet_rebuilds[1].load(Relaxed),
                c.packet_rebuilds[2].load(Relaxed),
                c.packet_rebuilds[3].load(Relaxed),
                c.packet_rebuilds[4].load(Relaxed),
                c.packet_rebuilds[5].load(Relaxed),
                c.packet_rebuilds[6].load(Relaxed),
                c.packet_rebuilds[7].load(Relaxed),
                c.packet_rebuilds[8].load(Relaxed),
                c.packet_rebuilds[9].load(Relaxed),
                c.packet_rebuilds[10].load(Relaxed),
                c.packet_rebuilds[11].load(Relaxed),
                c.site_builds.load(Relaxed),
                c.site_lends.load(Relaxed),
                c.site_returns.load(Relaxed),
                c.site_interface_lends.load(Relaxed),
                c.site_evictions.load(Relaxed),
            ),
        );
    }
}
