//! Resolve only mismatched live backing bytes in the native command order.
use super::{alias_geometry::AliasGeometry, intervals::Intervals, *};
use crate::graphics::guest_memory::raw_words::{SeedRange, WordLoan, Words};
use std::borrow::Cow;
mod observed;
mod points;
mod preflight;
pub(super) use points::MaterialPlans;
mod replicas;
mod selection;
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
    Image(Image),
    /// The raw pool already has these bytes. The image identity only avoids
    /// a redundant upload; it is no longer the producer keeping them alive.
    Mirrored(nvn::WeakSurface),
}

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct Aliases {
    current: Intervals<OwnerPlane>,
    observed: observed::Observed,
    replicas: replicas::Replicas,
    words: Words,
    reported: u8,
}

pub(super) struct Cut<'a> {
    accepted: &'a Aliases,
    pending: Aliases,
    saved_probes: usize,
}

pub(super) struct Access {
    pub image: Image,
    pub read: bool,
    pub write: bool,
}

pub(in crate::graphics::guest_memory) struct AliasBatch<'a> {
    pub programs: Cow<'a, [nvn::Program]>,
    pending: Aliases,
    bridges: usize,
    bytes: u64,
}

impl Resources {
    pub fn submit_texels(
        &mut self,
        device: &mut nvn::Device,
        work: nvn::Program,
    ) -> Result<(), BootFault> {
        self.import_guarded_images(device, work.texture_surfaces())?;
        let (points, _) = self.images.alias_points(&self.pools, &work)?;
        let programs = [work];
        let batch = self.aliases.prepare(
            device,
            &programs,
            std::iter::once(&*points),
            LinkImages::new(&self.images, &self.pools),
            &[],
            WordLoan::new(self.space.as_ref(), None),
        )?;
        device.submit(&batch.programs).map_err(fault)?;
        self.aliases.commit(batch);
        Ok(())
    }

    /// Only an actual SDK CPU read asks for a standalone copy before readback.
    pub fn prepare_texel_read(
        &mut self,
        device: &mut nvn::Device,
        raw: &[nvn::PhysicalSlice],
        image: Option<(&nvn::Surface, &[nvn::TextureRegion])>,
    ) -> Result<(), BootFault> {
        self.import_guarded_images(device, image.iter().map(|(s, _)| *s))?;
        let raw = raw
            .iter()
            .map(|s| nvn::PhysicalAccess {
                address: s.address(),
                size: s.size(),
                read: true,
                write: false,
                overwrite: false,
            })
            .collect::<Vec<_>>();
        let mut images = Vec::new();
        if let Some((surface, regions)) = image {
            let mut entries = self.images.0.lock().map_err(fault)?;
            for &region in regions {
                entries.collect_use(
                    &self.pools,
                    &nvn::TextureAccess {
                        surface: surface.clone(),
                        region,
                        read: true,
                        write: false,
                        overwrite: false,
                    },
                    &mut images,
                )?;
            }
        }
        let mut cut = self.aliases.cut();
        let mut bridges = Vec::new();
        cut.operation::<false>(&raw, images.iter(), &mut [0; 4])?
            .append(0, &mut bridges)?;
        if bridges.is_empty() {
            self.aliases.replicas = cut.finish().replicas;
            return Ok(());
        }
        let work = device
            .compile(|r| {
                for transfer in &bridges {
                    let geometry = &transfer.image.geometry;
                    let shape = geometry.region.as_ref().unwrap();
                    let surface = &transfer.image.surface;
                    let mask = Some(transfer.mask.as_slice());
                    if transfer.to_raw {
                        r.retile(surface, &geometry.backing, shape, mask)?;
                    } else {
                        r.detile(&geometry.backing, surface, shape, mask)?;
                    }
                }
                Ok(())
            })
            .map_err(fault)?;
        device.submit(&[work]).map_err(fault)?;
        let pending = cut.finish();
        self.aliases.accept(pending);
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Copies {
    to_raw: Groups,
    to_image: Groups,
}

type Groups = BTreeMap<usize, (Image, Vec<Range<u64>>)>;

impl Aliases {
    fn cut(&mut self) -> Cut<'_> {
        // Only the accepted byte ledger is authoritative. Loan the optional
        // readiness index to this cut; on failure discard it, never promote it.
        let replicas = std::mem::take(&mut self.replicas);
        Cut {
            accepted: self,
            pending: Self {
                replicas,
                ..Default::default()
            },
            saved_probes: 0,
        }
    }

    pub fn commit(&mut self, batch: AliasBatch<'_>) {
        self.accept(batch.pending);
        if batch.bridges != 0 && self.reported < 4 {
            self.reported += 1;
            eprintln!(
                "nvn: accepted {} ordered GPU image/raw alias transfers, {} exact texel bytes",
                batch.bridges, batch.bytes,
            );
        }
    }

    fn accept(&mut self, pending: Self) {
        self.observed.invalidate(&pending.current);
        self.current.commit(pending.current);
        self.words.commit(pending.words);
        self.replicas = pending.replicas;
    }

    pub fn retire(&mut self, range: Range<u64>) {
        self.words.retire(range.clone());
        self.observed.forget(&range);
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
        self.words.invalidate(range.clone());
        self.observed.forget(&range);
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
        cut.pending.apply_cpu_seeds(seeds);
        let mut audit = preflight::Audit::begin();
        cut.project_words(points.clone().flatten(), &mut loan, audit.is_some());
        let mut selected = Cow::Borrowed(programs);
        let mut bridge_count = 0;
        let mut bytes = 0;
        for (index, points) in points.enumerate() {
            let mut selection = selection::Stats::default();
            let mut bridges = Vec::new();
            let mut launches = Vec::new();
            for point in points {
                let reachable = cut.select(point, &mut loan, &mut selection, audit.is_some());
                loan.finish_operation();
                let prepared = reachable
                    .map(|slots| point.link(slots, device, &mut images, &mut selection))
                    .transpose()?;
                let slices = prepared.as_ref().map(|p| point.slices(p));
                let operands = point.operands(slices.as_deref());
                let copies = if let Some(audit) = &mut audit {
                    cut.operation::<true>(&point.raw, operands, &mut audit.source_visits)?
                } else {
                    cut.operation::<false>(&point.raw, operands, &mut [0; 4])?
                };
                if let Some(prepared) = prepared
                    && !prepared.bindings.is_empty()
                {
                    launches.push(nvn::LaunchMaterials {
                        at: point.index,
                        bindings: prepared.bindings,
                    });
                }
                if let Some(producer) = programs[index].raw_producer(point.index) {
                    for r in point.raw.iter().filter(|r| r.write) {
                        cut.pending.words.record(
                            &cut.accepted.words,
                            &producer,
                            r.address..r.address + r.size,
                        );
                    }
                }
                copies.append(point.index, &mut bridges)?;
            }
            if audit.is_some() {
                selection.report(index);
            }
            if selection.deferred != 0 {
                platform::frame_trace::event(
                    "nvn_ordered_material",
                    format_args!(
                        "deferred_slots={} omitted_slots={} full_materials={}",
                        selection.deferred, selection.omitted, selection.full_materials
                    ),
                );
            }
            if bridges.is_empty() && !programs[index].needs_materials() {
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
            selected.to_mut()[index] = device
                .encode_ordered(&programs[index], &transfers, &launches)
                .map_err(fault)?;
        }
        platform::frame_trace::event(
            "nvn_alias",
            format_args!(
                "programs={} saved_range_visits={}",
                programs.len(),
                cut.saved_probes
            ),
        );
        Ok(AliasBatch {
            programs: selected,
            pending: cut.finish(),
            bridges: bridge_count,
            bytes,
        })
    }
}

impl Cut<'_> {
    pub fn finish(self) -> Aliases {
        self.pending
    }

    fn operation<'a, const AUDIT: bool>(
        &mut self,
        raw: &[nvn::PhysicalAccess],
        images: impl Iterator<Item = &'a Access> + Clone,
        source_visits: &mut [u64; 4],
    ) -> Result<Copies, BootFault> {
        let mut work = Copies::default();
        replicas::check_writers(raw, images.clone())?;
        for bytes in raw {
            let span = bytes.address..bytes.address + bytes.size;
            if bytes.read || (bytes.write && !bytes.overwrite) {
                self.visit(span, |part, source| {
                    if let OwnerPlane::Image(image) = source {
                        group(&mut work.to_raw, image, part);
                    }
                });
            }
        }
        for access in images.clone().filter(|a| a.read) {
            let image = &access.image;
            if self.pending.replicas.has(image) {
                self.saved_probes += image.geometry.ranges.len();
                continue;
            }
            self.accepted.current.visible_ranges(
                &self.pending.current,
                &image.geometry.ranges,
                |part, source| {
                    match source {
                        OwnerPlane::Image(prior)
                            if prior.surface.identity() == image.surface.identity() =>
                        {
                            return;
                        }
                        OwnerPlane::Mirrored(prior) if prior.matches(&image.surface) => return,
                        OwnerPlane::Image(prior) => {
                            group(&mut work.to_raw, prior, part.clone());
                        }
                        _ => {}
                    }
                    if AUDIT {
                        let index = match source {
                            OwnerPlane::CpuSeed => 0,
                            OwnerPlane::Raw => 1,
                            OwnerPlane::Image(_) => 2,
                            OwnerPlane::Mirrored(_) => 3,
                        };
                        source_visits[index] += part.end - part.start;
                    }
                    group(&mut work.to_image, image, part);
                },
            );
        }
        // Both transfer directions see the original operation cut. Publish
        // their replicas before applying the ordinary operation's writes.
        for (_, spans) in work.to_raw.values() {
            for span in spans {
                self.pending.words.invalidate(span.clone());
            }
        }
        for (image, spans) in work.to_raw.values().chain(work.to_image.values()) {
            let mirror = OwnerPlane::Mirrored(image.surface.downgrade());
            for span in spans {
                self.pending.current.set(span.clone(), mirror.clone());
            }
        }
        for access in images.clone().filter(|a| a.read || a.write) {
            self.pending.replicas.admit(&access.image);
        }
        for bytes in raw.iter().filter(|bytes| bytes.write) {
            let range = bytes.address..bytes.address + bytes.size;
            self.pending.write_raw_plane(range, OwnerPlane::Raw);
        }
        for access in images.filter(|a| a.write) {
            let bounds = replicas::bounds(&access.image);
            self.pending.words.invalidate(bounds.clone());
            self.pending
                .replicas
                .invalidate(&bounds, Some(access.image.surface.identity()));
            for span in &access.image.geometry.ranges {
                self.pending
                    .current
                    .set(span.clone(), OwnerPlane::Image(access.image.clone()));
            }
        }
        Ok(work)
    }

    fn visit(&self, range: Range<u64>, f: impl FnMut(Range<u64>, &OwnerPlane)) {
        self.accepted
            .current
            .visible(&self.pending.current, range, f);
    }
}

impl Copies {
    pub fn append(self, index: usize, out: &mut Vec<Bridge>) -> Result<(), BootFault> {
        for (direction, groups) in [(true, self.to_raw), (false, self.to_image)] {
            let start = out.len();
            for (_, (image, mut ranges)) in groups {
                if let Err(reason) = &image.geometry.region {
                    return Err(unsupported("NVN GPU image alias", reason));
                }
                let base = image.geometry.backing.address();
                ranges.sort_unstable_by_key(|r| r.start);
                let mut mask: Vec<Range<u64>> = Vec::new();
                for r in ranges {
                    let relative = r.start - base..r.end - base;
                    if let Some(prev) = mask.last_mut().filter(|p| p.end >= relative.start) {
                        prev.end = prev.end.max(relative.end);
                    } else {
                        mask.push(relative);
                    }
                }
                out.push(Bridge {
                    index,
                    image,
                    mask,
                    to_raw: direction,
                });
            }
            // These acquisitions all read the raw plane at the same cut.
            // Keep the original order within each destination subresource.
            if !direction {
                out[start..].sort_by_key(|b| {
                    (
                        b.image.surface.identity(),
                        b.image.geometry.region.as_ref().unwrap().subresource(),
                    )
                });
            }
        }
        Ok(())
    }
}

pub(super) struct Bridge {
    pub index: usize,
    pub image: Image,
    pub mask: Vec<Range<u64>>,
    pub to_raw: bool,
}

fn group(groups: &mut Groups, image: &Image, part: Range<u64>) {
    groups
        .entry(Arc::as_ptr(&image.geometry) as usize)
        .or_insert_with(|| (image.clone(), Vec::new()))
        .1
        .push(part);
}

fn overlap(a: &Range<u64>, b: &Range<u64>) -> bool {
    a.start < b.end && b.start < a.end
}
