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
mod observation;
mod preflight;
mod publication;
use observation::HostVisible;
mod rows;
pub(super) use material::MaterialPlans;
mod prefix;
mod replicas;
mod selection;
mod state;
pub(in crate::graphics::guest_memory) use prefix::{AliasPrefix, Choices};
use state::{Cut, CutState};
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
    direct: usize,
}

impl AliasBatch<'_> {
    pub fn submit(&self, device: &mut nvn::Device) -> Result<nvn::Submission, BootFault> {
        self.submit_after(device, None)
    }

    pub fn submit_after(
        &self,
        device: &mut nvn::Device,
        producer: Option<&nvn::Submission>,
    ) -> Result<nvn::Submission, BootFault> {
        let receipt = self
            .programs
            .submit_after(device, producer)
            .map_err(fault)?;
        if self.direct != 0 {
            platform::frame_trace::event(
                "nvn_alias_image_replica",
                format_args!("batch={} copies={}", receipt.value(), self.direct,),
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

impl Aliases {
    fn cut(&mut self) -> Cut<'_> {
        let replicas = std::mem::take(&mut self.replicas);
        Cut::new(
            self,
            CutState {
                pending: Pending {
                    replicas,
                    ..Default::default()
                },
                ..Default::default()
            },
        )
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
        let mut released = 0;
        for range in receipt.released_timestamps() {
            if self
                .current
                .overlaps(range.clone())
                .next()
                .is_some_and(|(part, plane)| {
                    part == range && matches!(plane, OwnerPlane::Raw | OwnerPlane::Mirrored(_))
                })
            {
                self.host_visible
                    .set(range, HostVisible::new(receipt.clone()));
                released += 1;
            }
        }
        if released != 0 {
            platform::frame_trace::event(
                "nvn_timestamp_host_release",
                format_args!("batch={} ranges={released}", receipt.value()),
            );
        }
        if batch.bridges != 0 && self.reported < 4 {
            self.reported += 1;
            eprintln!(
                "nvn: accepted {} ordered GPU alias transfers ({} direct image replicas), {} exact texel bytes",
                batch.bridges, batch.direct, batch.bytes,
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
        let mut prefix = self.prefix();
        prefix.seed(self, seeds);
        for (program, points) in programs.iter().zip(points) {
            prefix.append(self, device, program, points, &mut images, &mut loan, None)?;
            loan.finish_operation();
        }
        prefix.finish(self, device, programs)
    }
}

pub(super) struct Bridge {
    pub index: usize,
    pub image: Image,
    pub mask: Vec<Range<u64>>,
    pub to_raw: bool,
    pub replica: Option<Box<nvn::ImageReplica>>,
}

impl Bridge {
    fn bytes(&self) -> u64 {
        let ranges = if self.replica.is_some() {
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
