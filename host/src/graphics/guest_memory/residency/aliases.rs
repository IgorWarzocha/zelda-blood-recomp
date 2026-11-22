//! Resolve only mismatched live backing bytes in the native command order.
use super::{alias_geometry::AliasGeometry, intervals::Intervals, *};
use crate::graphics::guest_memory::raw_words::{SeedRange, WordLoan, Words};
mod copies;
use copies::{Copies, SealedCopies};
mod material;
mod operation;
mod planes;
mod points;
use planes::Planes;
mod preflight;
mod publication;
mod rows;
pub(super) use material::MaterialPlans;
mod replicas;
mod selection;
mod writes;
pub(in crate::graphics::guest_memory) use selection::{AliasPoint, LinkImages};

#[derive(Clone)]
pub(super) struct Image {
    pub surface: nvn::Surface,
    pub geometry: Arc<AliasGeometry>,
}

impl PartialEq for Image {
    fn eq(&self, other: &Self) -> bool {
        self.surface.identity() == other.surface.identity()
            && Arc::ptr_eq(&self.geometry, &other.geometry)
    }
}

#[derive(Clone, PartialEq)]
enum OwnerPlane {
    Raw,
    CpuSeed,
    Image(Arc<Image>),
    /// The raw pool already has these bytes. The image identity only avoids
    /// a redundant upload; it is no longer the producer keeping them alive.
    Mirrored(nvn::WeakSurface),
}

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct Aliases {
    current: Planes,
    host_visible: Intervals<HostVisible>,
    replicas: replicas::Replicas,
    words: Words,
    reported: u8,
}

#[derive(Default)]
pub(super) struct Pending {
    current: Planes,
    replicas: replicas::Replicas,
    image_writes: writes::Journal,
    raw_writes: writes::RawJournal,
    words: Words,
    events: [usize; 3],
}

pub(super) struct Cut<'a> {
    accepted: &'a Aliases,
    pending: Pending,
    saved_probes: usize,
    read_group_hits: usize,
    read_group_rows: usize,
    read_groups_built: usize,
    read_group_declines: usize,
    producer_hits: usize,
    producer_misses: usize,
    producer_ranges_saved: usize,
    producer_ranges_written: usize,
    writer_proof_hits: usize,
    writer_checks: usize,
    authority_splice_calls: usize,
    authority_splice_removed: usize,
    authority_splice_inserted: usize,
    authority_splice_retained: usize,
    raw_plane_reuses: usize,
    raw_plane_updates: usize,
    raw_work_wall_ns: [u64; 4],
    mirror_source_ranges: usize,
    mirror_ranges: usize,
    image_replica_copies: usize,
    image_replica_ranges: usize,
    mirror_splice_calls: usize,
    mirror_splice_removed: usize,
    mirror_splice_inserted: usize,
    mirror_splice_retained: usize,
}

pub(super) struct Access {
    pub image: Image,
    pub read: bool,
    pub write: bool,
}

pub(in crate::graphics::guest_memory) struct AliasBatch<'a> {
    programs: nvn::LinkedBatch<'a>,
    pending: Pending,
    bridges: usize,
    bytes: u64,
}

impl AliasBatch<'_> {
    pub fn submit(&self, device: &mut nvn::Device) -> Result<nvn::Submission, BootFault> {
        self.programs.submit(device).map_err(fault)
    }

    pub fn submit_seeded(
        &self,
        device: &mut nvn::Device,
        seed: Option<nvn::Program>,
    ) -> Result<nvn::Submission, BootFault> {
        self.programs.submit_seeded(device, seed).map_err(fault)
    }
}

impl Resources {
    pub fn submit_texels(
        &mut self,
        device: &mut nvn::Device,
        work: nvn::Program,
    ) -> Result<(), BootFault> {
        self.import_guarded_images(device, work.texture_surfaces())?;
        let plan = self.images.alias_points(&self.pools, &work)?;
        let programs = [work];
        let batch = self.aliases.prepare(
            device,
            &programs,
            std::iter::once(&*plan.points),
            LinkImages::new(&self.images, &self.pools),
            &[],
            WordLoan::new(self.space.as_ref(), None),
        )?;
        let receipt = batch.submit(device)?;
        self.aliases.commit(batch, &receipt);
        Ok(())
    }
}

#[derive(Clone)]
struct HostVisible(nvn::Submission);

impl PartialEq for HostVisible {
    fn eq(&self, other: &Self) -> bool {
        self.0.value() == other.0.value()
    }
}

impl Aliases {
    fn cut(&mut self) -> Cut<'_> {
        // Only the accepted byte ledger is authoritative. Loan the optional
        // readiness index to this cut; on failure discard it, never promote it.
        let replicas = std::mem::take(&mut self.replicas);
        Cut {
            accepted: self,
            pending: Pending {
                replicas,
                ..Default::default()
            },
            saved_probes: 0,
            read_group_hits: 0,
            read_group_rows: 0,
            read_groups_built: 0,
            read_group_declines: 0,
            producer_hits: 0,
            producer_misses: 0,
            producer_ranges_saved: 0,
            producer_ranges_written: 0,
            writer_proof_hits: 0,
            writer_checks: 0,
            authority_splice_calls: 0,
            authority_splice_removed: 0,
            authority_splice_inserted: 0,
            authority_splice_retained: 0,
            raw_plane_reuses: 0,
            raw_plane_updates: 0,
            raw_work_wall_ns: [0; 4],
            mirror_source_ranges: 0,
            mirror_ranges: 0,
            image_replica_copies: 0,
            image_replica_ranges: 0,
            mirror_splice_calls: 0,
            mirror_splice_removed: 0,
            mirror_splice_inserted: 0,
            mirror_splice_retained: 0,
        }
    }

    pub fn commit(&mut self, batch: AliasBatch<'_>, receipt: &nvn::Submission) {
        if batch.pending.events[0] != 0
            && platform::frame_trace::event_enabled("nvn_event_device_issue")
        {
            let [signals, adds, known] = batch.pending.events;
            platform::frame_trace::event(
                "nvn_event_device_issue",
                format_args!(
                    "batch={} signals={signals} adds={adds} known={known}",
                    receipt.value()
                ),
            );
        }
        self.accept(batch.pending, Some(receipt));
        if batch.bridges != 0 && self.reported < 4 {
            self.reported += 1;
            eprintln!(
                "nvn: accepted {} ordered GPU image/raw alias transfers, {} exact texel bytes",
                batch.bridges, batch.bytes,
            );
        }
    }

    fn accept(&mut self, pending: Pending, receipt: Option<&nvn::Submission>) {
        self.host_visible.remove_overlaps(&pending.current);
        pending.raw_writes.invalidate(&mut self.host_visible);
        // The producer plane can stay the same while its contents change.
        // Invalidate those writes even when no byte-ledger update was needed.
        pending.image_writes.invalidate(&mut self.host_visible);
        self.current.commit(pending.current);
        self.words.commit(pending.words, receipt);
        self.replicas = pending.replicas;
    }

    pub fn retire(&mut self, range: Range<u64>) {
        self.host_visible.remove(range.clone());
        self.words.retire(range.clone());
        self.replicas.invalidate(&range, None);
        self.current.remove(range);
    }

    pub(in crate::graphics::guest_memory) fn unowned(&self, range: Range<u64>) -> Vec<Range<u64>> {
        self.current.gaps(range)
    }

    pub fn cpu_seed_covers(&self, range: Range<u64>) -> bool {
        self.current
            .overlaps(range.clone())
            .next()
            .is_some_and(|(part, owner)| part == range && matches!(owner, OwnerPlane::CpuSeed))
    }

    pub fn apply_cpu_seeds(&mut self, seeds: &[SeedRange]) {
        for seed in seeds {
            self.write_raw_plane(seed.range.clone(), OwnerPlane::CpuSeed);
            self.words.seed(seed);
        }
    }

    fn write_raw_plane(&mut self, range: Range<u64>, plane: OwnerPlane) {
        self.host_visible.remove(range.clone());
        self.words.invalidate(range.clone());
        self.replicas.invalidate(&range, None);
        self.current.set(range, plane);
    }

    pub fn prepare<'a, 'p>(
        &mut self,
        device: &mut nvn::Device,
        programs: &'a [nvn::Program],
        points: impl Iterator<Item = &'p [AliasPoint]> + Clone,
        mut images: LinkImages<'_>,
        seeds: &[SeedRange],
        mut loan: WordLoan<'_>,
    ) -> Result<AliasBatch<'a>, BootFault> {
        let _trace = platform::frame_trace::Span::begin(
            "nvn_issue_aliases",
            format_args!("programs={}", programs.len()),
        );
        let mut cut = self.cut();
        cut.apply_cpu_seeds(seeds);
        let mut audit = preflight::Audit::begin();
        cut.project_words(points.clone().flatten(), &mut loan, audit.is_some());
        let mut selected = nvn::OrderedBatch::new(programs);
        let mut bridge_count = 0;
        let mut bytes = 0;
        let mut raw_operands = Vec::new();
        for (index, points) in points.enumerate() {
            let mut selection = selection::Stats::default();
            let mut bridges = Vec::new();
            let mut launches = Vec::new();
            for point in points {
                // Live guest registration is qualified on the original rows
                // once for this operation under the issue owner. All consumers
                // below share that same cut; no registration receipts are cloned.
                raw_operands.clear();
                raw_operands.extend(
                    programs[index].access_points()[point.source_point]
                        .physical
                        .guest_physical(),
                );
                let writes = || raw_operands.iter().copied().filter(|r| r.write);
                let reachable = cut.select(
                    point,
                    &raw_operands,
                    &mut loan,
                    &mut selection,
                    audit.is_some(),
                );
                let producer = programs[index].raw_producer(point.index);
                let event_value = producer.as_ref().and_then(|producer| {
                    cut.accepted
                        .words
                        .event_result(&cut.pending.words, &mut loan, producer)
                });
                if let Some(nvn::RawProducer::Event { add, .. }) = &producer {
                    cut.pending.events[0] += 1;
                    cut.pending.events[1] += usize::from(*add);
                    cut.pending.events[2] += usize::from(event_value.is_some());
                }
                loan.finish_operation();
                let prepared = reachable
                    .map(|slots| point.link(slots, device, &mut images, &mut selection))
                    .transpose()?;
                let groups = prepared.as_ref().map(|p| point.selected_groups(p));
                let operands = point.groups(groups.as_deref());
                let copies = if let Some(audit) = &mut audit {
                    cut.operation::<true>(
                        raw_operands.iter().copied(),
                        writes(),
                        operands,
                        programs[index].predicates_image_writes(),
                        point.writers.as_ref(),
                        &mut audit.source_visits,
                    )?
                } else {
                    cut.operation::<false>(
                        raw_operands.iter().copied(),
                        writes(),
                        operands,
                        programs[index].predicates_image_writes(),
                        point.writers.as_ref(),
                        &mut [0; 4],
                    )?
                };
                if let Some(prepared) = prepared
                    && !prepared.bindings.is_empty()
                {
                    launches.push(nvn::LaunchMaterials {
                        at: point.index,
                        bindings: prepared.bindings,
                    });
                }
                if let Some(producer) = producer {
                    for r in writes() {
                        cut.pending.words.record(
                            &cut.accepted.words,
                            &producer,
                            r.address..r.address + r.size,
                            event_value,
                        );
                    }
                }
                copies.append(point.index, &mut bridges)?;
            }
            if audit.is_some() {
                selection.report(index);
            }
            selection.emit_materials();
            if bridges.is_empty() && !programs[index].needs_linking() {
                continue;
            }
            if let Some(audit) = &mut audit {
                audit.inspect(index, programs, points.len(), &bridges)?;
            }
            let transfers = bridges
                .iter()
                .map(|b| {
                    let shape = &b.image.geometry;
                    bytes += b.mask.iter().map(|r| r.end - r.start).sum::<u64>();
                    nvn::AliasTransfer {
                        before: b.index,
                        image: &b.image.surface,
                        raw: &shape.backing,
                        region: shape.region.as_ref().unwrap(),
                        mask: &b.mask,
                        to_raw: b.to_raw,
                    }
                })
                .collect::<Vec<_>>();
            bridge_count += transfers.len();
            let reused = selected
                .link(device, index, &transfers, &launches)
                .map_err(fault)?;
            selection.emit_encoding(launches.len(), transfers.len(), reused);
        }
        platform::frame_trace::event(
            "nvn_alias",
            format_args!(
                "programs={} saved_range_visits={} ready_group_hits={} ready_group_rows={} ready_groups_built={} ready_group_declines={} ready_group_cache_bytes={} producer_hits={} producer_misses={} producer_ranges_saved={} producer_ranges_written={} write_journal_geometries={} writer_proof_hits={} writer_checks={} authority_splice_calls={} authority_splice_removed={} authority_splice_inserted={} authority_splice_retained={} raw_plane_reuses={} raw_plane_updates={} raw_write_records={} raw_check_wall_ns={} raw_invalidate_wall_ns={} raw_journal_wall_ns={} raw_mutation_wall_ns={} mirror_source_ranges={} mirror_ranges={} image_replica_copies={} image_replica_ranges={} mirror_splice_calls={} mirror_splice_removed={} mirror_splice_inserted={} mirror_splice_retained={}",
                programs.len(),
                cut.saved_probes,
                cut.read_group_hits,
                cut.read_group_rows,
                cut.read_groups_built,
                cut.read_group_declines,
                cut.pending.replicas.group_cache_bytes(),
                cut.producer_hits,
                cut.producer_misses,
                cut.producer_ranges_saved,
                cut.producer_ranges_written,
                cut.pending.image_writes.len(),
                cut.writer_proof_hits,
                cut.writer_checks,
                cut.authority_splice_calls,
                cut.authority_splice_removed,
                cut.authority_splice_inserted,
                cut.authority_splice_retained,
                cut.raw_plane_reuses,
                cut.raw_plane_updates,
                cut.pending.raw_writes.len(),
                cut.raw_work_wall_ns[0],
                cut.raw_work_wall_ns[1],
                cut.raw_work_wall_ns[2],
                cut.raw_work_wall_ns[3],
                cut.mirror_source_ranges,
                cut.mirror_ranges,
                cut.image_replica_copies,
                cut.image_replica_ranges,
                cut.mirror_splice_calls,
                cut.mirror_splice_removed,
                cut.mirror_splice_inserted,
                cut.mirror_splice_retained,
            ),
        );
        Ok(AliasBatch {
            programs: selected.finish(device).map_err(fault)?,
            pending: cut.finish(),
            bridges: bridge_count,
            bytes,
        })
    }
}

pub(super) struct Bridge {
    pub index: usize,
    pub image: Image,
    pub mask: Vec<Range<u64>>,
    pub to_raw: bool,
}

fn overlap(a: &Range<u64>, b: &Range<u64>) -> bool {
    a.start < b.end && b.start < a.end
}
