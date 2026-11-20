//! Resolve only mismatched live backing bytes in the native command order.
use super::{alias_geometry::AliasGeometry, intervals::Intervals, *};
use std::borrow::Cow;
mod observed;
mod replicas;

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
    Image { image: Image, mirrored: bool },
}

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct Aliases {
    current: Intervals<OwnerPlane>,
    observed: observed::Observed,
    replicas: replicas::Replicas,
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

pub(in crate::graphics::guest_memory) struct AliasPoint {
    index: usize,
    raw: Vec<nvn::PhysicalAccess>,
    images: Vec<Access>,
}

pub(in crate::graphics::guest_memory) struct AliasBatch<'a> {
    pub programs: Cow<'a, [nvn::Program]>,
    pending: Aliases,
    bridges: usize,
    bytes: u64,
}

impl Registry {
    pub(in crate::graphics::guest_memory) fn alias_points(
        &self,
        pools: &Pools,
        program: &nvn::Program,
    ) -> Result<(Vec<AliasPoint>, bool), BootFault> {
        let mut rows = Vec::new();
        let mut virtual_owner = false;
        let mut entries = self.0.lock().map_err(fault)?;
        for point in program.access_points() {
            let raw: Vec<_> = point
                .physical
                .iter()
                .copied()
                .filter(|access| pools.guest_physical(access.address..access.address + access.size))
                .collect();
            let mut images = Vec::new();
            for texture in &point.images {
                virtual_owner |= entries.collect_use(pools, texture, &mut images)?;
            }
            if !raw.is_empty() || !images.is_empty() {
                rows.push(AliasPoint {
                    index: point.index,
                    raw,
                    images,
                });
            }
        }
        Ok((rows, virtual_owner))
    }
}

impl Entries {
    fn collect_use(
        &mut self,
        pools: &Pools,
        texture: &nvn::TextureAccess,
        images: &mut Vec<Access>,
    ) -> Result<bool, BootFault> {
        let Some(owner) = self.owners.get_mut(&texture.surface.identity()) else {
            return Ok(false);
        };
        let virtual_owner = owner.pool.is_virtual();
        for geometry in owner.alias_geometry(pools, texture.region)? {
            images.push(Access {
                image: Image {
                    surface: texture.surface.clone(),
                    geometry: geometry.clone(),
                },
                read: texture.read || (texture.write && !texture.overwrite),
                write: texture.write,
            });
        }
        Ok(virtual_owner)
    }
}

impl Resources {
    pub fn submit_texels(
        &mut self,
        device: &mut nvn::Device,
        work: nvn::Program,
    ) -> Result<(), BootFault> {
        self.import_guarded_images(device, work.texture_accesses().iter().map(|a| &a.surface))?;
        let (points, _) = self.images.alias_points(&self.pools, &work)?;
        let programs = [work];
        let batch = self.aliases.prepare(device, &programs, [&*points], &[])?;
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
        cut.operation(&raw, &images)?.append(0, &mut bridges)?;
        if bridges.is_empty() {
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
        self.aliases.observed.invalidate(&pending.current);
        self.aliases.current.commit(pending.current);
        self.aliases.replicas = pending.replicas;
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
    fn cut(&self) -> Cut<'_> {
        Cut {
            accepted: self,
            pending: Self {
                replicas: self.replicas.clone(),
                ..Default::default()
            },
            saved_probes: 0,
        }
    }

    pub fn commit(&mut self, batch: AliasBatch<'_>) {
        self.observed.invalidate(&batch.pending.current);
        self.current.commit(batch.pending.current);
        self.replicas = batch.pending.replicas;
        if batch.bridges != 0 && self.reported < 4 {
            self.reported += 1;
            eprintln!(
                "nvn: accepted {} ordered GPU image/raw alias transfers, {} exact texel bytes",
                batch.bridges, batch.bytes,
            );
        }
    }

    pub fn retire(&mut self, range: Range<u64>) {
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

    pub fn cpu_seed(&mut self, range: Range<u64>) {
        self.write_raw_plane(range, OwnerPlane::CpuSeed);
    }

    fn write_raw_plane(&mut self, range: Range<u64>, plane: OwnerPlane) {
        self.observed.forget(&range);
        self.replicas.invalidate(&range, None);
        self.current.set(range, plane);
    }

    pub fn prepare<'a, 'p>(
        &self,
        device: &nvn::Device,
        programs: &'a [nvn::Program],
        points: impl IntoIterator<Item = &'p [AliasPoint]>,
        seeds: &[Range<u64>],
    ) -> Result<AliasBatch<'a>, BootFault> {
        let _trace = platform::frame_trace::Span::begin(
            "nvn_issue_aliases",
            format_args!("programs={}", programs.len()),
        );
        let mut cut = self.cut();
        for seed in seeds {
            cut.pending.cpu_seed(seed.clone());
        }
        let mut selected = Cow::Borrowed(programs);
        let mut bridge_count = 0;
        let mut bytes = 0;
        for (index, points) in points.into_iter().enumerate() {
            let mut bridges = Vec::new();
            for point in points {
                cut.operation(&point.raw, &point.images)?
                    .append(point.index, &mut bridges)?;
            }
            if bridges.is_empty() {
                continue;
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
                .interleave_aliases(&programs[index], &transfers)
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

    pub fn operation(
        &mut self,
        raw: &[nvn::PhysicalAccess],
        images: &[Access],
    ) -> Result<Copies, BootFault> {
        let mut work = Copies::default();
        replicas::check_writers(raw, images)?;
        for bytes in raw {
            let span = bytes.address..bytes.address + bytes.size;
            if bytes.read || (bytes.write && !bytes.overwrite) {
                self.visit(span, |part, source| {
                    if let OwnerPlane::Image {
                        image,
                        mirrored: false,
                    } = source
                    {
                        group(&mut work.to_raw, image, part);
                    }
                });
            }
        }
        for access in images.iter().filter(|a| a.read) {
            let image = &access.image;
            if self.pending.replicas.has(image) {
                self.saved_probes += image.geometry.ranges.len();
                continue;
            }
            self.accepted.current.visible_ranges(
                &self.pending.current,
                &image.geometry.ranges,
                |part, source| {
                    if let OwnerPlane::Image {
                        image: prior,
                        mirrored,
                    } = source
                    {
                        if prior.surface.identity() == image.surface.identity() {
                            return;
                        }
                        if !mirrored {
                            group(&mut work.to_raw, prior, part.clone());
                        }
                    }
                    group(&mut work.to_image, image, part);
                },
            );
        }
        // Both transfer directions see the original operation cut. Publish
        // their replicas before applying the ordinary operation's writes.
        for (image, spans) in work.to_raw.values() {
            for span in spans {
                self.pending.current.set(
                    span.clone(),
                    OwnerPlane::Image {
                        image: image.clone(),
                        mirrored: true,
                    },
                );
            }
        }
        for (image, spans) in work.to_image.values() {
            for span in spans {
                self.pending.current.set(
                    span.clone(),
                    OwnerPlane::Image {
                        image: image.clone(),
                        mirrored: true,
                    },
                );
            }
        }
        for access in images.iter().filter(|a| a.read || a.write) {
            self.pending.replicas.admit(&access.image);
        }
        for bytes in raw.iter().filter(|bytes| bytes.write) {
            let range = bytes.address..bytes.address + bytes.size;
            self.pending.write_raw_plane(range, OwnerPlane::Raw);
        }
        for access in images.iter().filter(|a| a.write) {
            self.pending.replicas.invalidate(
                &replicas::bounds(&access.image),
                Some(access.image.surface.identity()),
            );
            for span in &access.image.geometry.ranges {
                self.pending.current.set(
                    span.clone(),
                    OwnerPlane::Image {
                        image: access.image.clone(),
                        mirrored: false,
                    },
                );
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
