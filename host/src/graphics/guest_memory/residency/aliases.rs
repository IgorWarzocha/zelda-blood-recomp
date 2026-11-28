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
pub(in crate::graphics::guest_memory) use points::AliasPoints;
mod observation;
mod preflight;
mod publication;
pub(in crate::graphics::guest_memory) use observation::{HostReleases, HostVisible};
mod rows;
pub(super) use material::MaterialPlans;
mod prefix;
mod replicas;
mod selection;
mod state;
pub(in crate::graphics::guest_memory) use prefix::{AliasPrefix, Choices};
use state::{Cut, CutState};
mod writer_ranges;
mod writes;
pub(in crate::graphics::guest_memory) use selection::{AliasPoint, LinkImages};
use writer_ranges::{ImageWriters, RawWriters};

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
    coverage_epoch: planes::CoverageEpoch,
    pub(in crate::graphics::guest_memory) host_visible: HostReleases,
    replicas: replicas::Replicas,
    words: Words,
    reported: u8,
}

#[derive(Default)]
pub(super) struct Pending {
    current: Planes,
    image_writes: writes::Journal,
    raw_writes: writes::RawJournal,
    words: Words,
    events: [usize; 3],
}

pub(super) struct Access {
    pub image: Image,
    pub read: bool,
    pub write: bool,
}

pub(in crate::graphics::guest_memory) struct AliasBatch<Programs = nvn::LinkedBatch> {
    programs: Programs,
    pending: Pending,
    replicas: replicas::Replicas,
    bridges: usize,
    bytes: u64,
    direct: usize,
}

impl AliasBatch<nvn::BatchRecording> {
    pub(in crate::graphics::guest_memory) fn finish(self) -> Result<AliasBatch, BootFault> {
        Ok(AliasBatch {
            programs: self.programs.finish().map_err(fault)?,
            pending: self.pending,
            replicas: self.replicas,
            bridges: self.bridges,
            bytes: self.bytes,
            direct: self.direct,
        })
    }
}

impl AliasBatch {
    pub fn submit_after_releasing(
        &self,
        aliases: &Aliases,
        device: &mut nvn::Device,
        producer: Option<&nvn::Submission>,
        raw: &[nvn::PhysicalSlice],
        blocked: usize,
    ) -> Result<nvn::Submission, BootFault> {
        self.submit_after_releasing_seeded(aliases, device, producer, raw, blocked, None)
    }

    pub fn submit_after_releasing_seeded(
        &self,
        aliases: &Aliases,
        device: &mut nvn::Device,
        producer: Option<&nvn::Submission>,
        raw: &[nvn::PhysicalSlice],
        blocked: usize,
        leading_seed: Option<nvn::Program>,
    ) -> Result<nvn::Submission, BootFault> {
        aliases.revoke_writers(&self.pending);
        let receipt = self
            .programs
            .submit_after_releasing_seeded(device, producer, raw, blocked, leading_seed)
            .map_err(fault)?;
        if self.direct != 0 {
            platform::frame_trace::event(
                "nvn_alias_image_replica",
                format_args!("batch={} copies={}", receipt.value(), self.direct,),
            );
        }
        if self.bridges != 0 {
            platform::frame_trace::event(
                "nvn_alias_transfers_accepted",
                format_args!(
                    "batch={} transfers={} direct={} exact_bytes={}",
                    receipt.value(),
                    self.bridges,
                    self.direct,
                    self.bytes,
                ),
            );
        }
        Ok(receipt)
    }
}

impl Resources {
    pub fn submit_texels(
        &mut self,
        device: &mut nvn::Device,
        work: nvn::Program,
    ) -> Result<(), BootFault> {
        self.import_guarded_images(device, work.texture_surfaces())?;
        let plan = self
            .images
            .entries()?
            .alias_points(self.pools.geometry(), &work)?;
        let programs = [work];
        let batch = self.aliases.prepare(
            device,
            &programs,
            std::iter::once(&*plan.points),
            LinkImages::new(&self.images, &self.pools),
            &[],
            WordLoan::new(self.space.as_ref(), None),
        )?;
        let receipt = batch.submit_after_releasing(&self.aliases, device, None, &[], 0)?;
        self.aliases.commit(batch, &receipt, &[]);
        Ok(())
    }
}

impl Aliases {
    pub(in crate::graphics::guest_memory) fn may_have_image(&self, range: &Range<u64>) -> bool {
        self.current.may_have_image(range)
    }

    pub(in crate::graphics::guest_memory) fn replicas_overlap(
        &self,
        prefix: Option<&AliasPrefix>,
        range: &Range<u64>,
    ) -> bool {
        match prefix {
            Some(prefix) => prefix.replicas_overlap(self, range),
            None => self.replicas.overlaps(range),
        }
    }

    pub fn commit(
        &mut self,
        batch: AliasBatch,
        receipt: &nvn::Submission,
        fault_releases: &[nvn::PhysicalSlice],
    ) {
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
        self.replicas = batch.replicas;
        self.commit_host_releases(fault_releases, receipt);
        if batch.bridges != 0 && self.reported < 4 {
            self.reported += 1;
            eprintln!(
                "nvn: accepted {} ordered GPU alias transfers ({} direct image replicas), {} exact texel bytes",
                batch.bridges, batch.direct, batch.bytes,
            );
        }
    }

    fn commit_host_releases(&self, spans: &[nvn::PhysicalSlice], receipt: &nvn::Submission) {
        let mut timestamps = receipt.released_timestamps().peekable();
        if spans.is_empty() && timestamps.peek().is_none() {
            return;
        }
        let mut committed = 0;
        let mut bytes = 0;
        let mut visible = self.host_visible.lock();
        // Both release classes consume the same accepted physical receipt
        // and final plane. Qualify against that plane under one ledger loan.
        let mut released = 0;
        for range in timestamps {
            released += usize::from(self.accept_raw_release(range, receipt, &mut visible.ranges));
        }
        for span in spans {
            let start = span.address();
            if self.accept_raw_release(start..start + span.size(), receipt, &mut visible.ranges) {
                committed += 1;
                bytes += span.size();
            }
        }
        drop(visible);
        if released != 0 {
            platform::frame_trace::event(
                "nvn_timestamp_host_release",
                format_args!("batch={} ranges={released}", receipt.value()),
            );
        }
        if !spans.is_empty() {
            platform::frame_trace::event(
                "nvn_fault_host_release",
                format_args!(
                    "batch={} nominated={} committed={committed} bytes={bytes}",
                    receipt.value(),
                    spans.len()
                ),
            );
        }
    }

    fn accept_raw_release(
        &self,
        range: Range<u64>,
        receipt: &nvn::Submission,
        visible: &mut Intervals<HostVisible>,
    ) -> bool {
        let mut cursor = range.start;
        for (part, plane) in self.current.overlaps(range.clone()) {
            if part.start != cursor || !matches!(plane, OwnerPlane::Raw | OwnerPlane::Mirrored(_)) {
                return false;
            }
            cursor = part.end;
        }
        if cursor != range.end {
            return false;
        }
        visible.set(range, HostVisible::new(receipt.clone()));
        true
    }

    fn revoke_writers(&self, pending: &Pending) {
        let mut visible = self.host_visible.lock();
        visible.ranges.remove_overlaps(&pending.current);
        pending.raw_writes.invalidate(&mut visible.ranges);
        // The producer plane can stay the same while its contents change.
        // Invalidate those writes even when no byte-ledger update was needed.
        pending.image_writes.invalidate(&mut visible.ranges);
    }

    pub(in crate::graphics::guest_memory) fn revoke_cpu_seeds(&self, seeds: &[SeedRange]) {
        let mut visible = self.host_visible.lock();
        for seed in seeds {
            visible.ranges.remove(seed.range.clone());
        }
    }

    fn accept(&mut self, pending: Pending, receipt: Option<&nvn::Submission>) {
        self.current.commit(pending.current);
        self.words.commit(pending.words, receipt);
    }

    pub fn retire(&mut self, range: Range<u64>) {
        self.host_visible.lock().ranges.remove(range.clone());
        self.words.retire(range.clone());
        self.replicas.retire(&range);
        self.current.remove(range);
        self.current.maybe_refresh_image_extents();
        self.coverage_epoch = planes::CoverageEpoch::default();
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
        self.current.maybe_refresh_image_extents();
    }

    fn write_raw_plane(&mut self, range: Range<u64>, plane: OwnerPlane) {
        self.words.invalidate(range.clone());
        self.replicas.invalidate(&range, None);
        self.current.set(range, plane);
    }

    pub fn prepare<'p>(
        &mut self,
        device: &mut nvn::Device,
        programs: &[nvn::Program],
        points: impl Iterator<Item = &'p [AliasPoint]> + Clone,
        mut images: LinkImages<'_>,
        seeds: &[SeedRange],
        mut loan: WordLoan<'_>,
    ) -> Result<AliasBatch, BootFault> {
        let _trace = platform::frame_trace::Span::begin(
            "nvn_issue_aliases",
            format_args!("programs={}", programs.len()),
        );
        let mut prefix = self.prefix(None);
        prefix.seed(self, seeds);
        for (program, points) in programs.iter().zip(points) {
            prefix.append(
                self,
                device,
                program,
                points,
                &mut images,
                &mut loan,
                None,
                Vec::new(),
                None,
            )?;
            loan.finish_operation();
        }
        if prefix.programs() != programs.len() {
            return Err(fault("ordered alias prefix changed programme sequence"));
        }
        prefix.seal(device)?.finish()
    }
}

pub(super) struct Bridge {
    pub index: usize,
    pub image: Image,
    pub mask: BridgeMask,
    pub to_raw: bool,
    pub replica: Option<Box<nvn::ImageReplica>>,
}

pub(super) enum BridgeMask {
    Exact(Vec<Range<u64>>),
    Repair(Box<nvn::tiling::DepthRepair>),
}

impl std::ops::Deref for BridgeMask {
    type Target = [Range<u64>];

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Exact(runs) => runs,
            Self::Repair(plan) => plan.required(),
        }
    }
}

impl Bridge {
    fn transfer(&self) -> nvn::AliasTransfer<'_> {
        let geometry = &self.image.geometry;
        nvn::AliasTransfer {
            before: self.index,
            image: &self.image.surface,
            raw: &geometry.backing,
            region: geometry.region.as_ref().unwrap(),
            mask: &self.mask,
            repair: match &self.mask {
                BridgeMask::Exact(_) => None,
                BridgeMask::Repair(plan) => Some(plan),
            },
            to_raw: self.to_raw,
            replica: self.replica.as_deref(),
        }
    }

    fn bytes(&self) -> u64 {
        let ranges: &[Range<u64>] = if self.replica.is_some() {
            &self.image.geometry.ranges
        } else {
            &self.mask
        };
        ranges.iter().map(|r| r.end - r.start).sum()
    }
}

fn overlap(a: &Range<u64>, b: &Range<u64>) -> bool {
    a.start < b.end && b.start < a.end
}
