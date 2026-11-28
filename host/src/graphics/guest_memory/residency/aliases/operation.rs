//! Apply one operation at its original byte-authority cut.
use super::*;

pub(super) enum Raw<'a> {
    Program(&'a nvn::PhysicalAccesses),
    Texels(&'a [nvn::PhysicalSlice]),
}

impl Raw<'_> {
    fn visit(
        &self,
        may_bridge: impl FnMut(Range<u64>) -> bool,
        mut visit: impl FnMut(nvn::PhysicalAccess, bool),
    ) {
        match self {
            Self::Program(access) => access.visit_alias_rows(may_bridge, visit),
            Self::Texels(slices) => {
                for slice in *slices {
                    visit(
                        nvn::PhysicalAccess {
                            address: slice.address(),
                            size: slice.size(),
                            read: true,
                            write: false,
                            overwrite: false,
                        },
                        true,
                    );
                }
            }
        }
    }
}

impl Cut<'_> {
    pub(super) fn apply_cpu_seeds(&mut self, seeds: &[SeedRange]) {
        for seed in seeds {
            self.write_raw_plane_inner(seed.range.clone(), OwnerPlane::CpuSeed, false);
            self.state.pending.words.seed(seed);
        }
    }

    fn write_raw_plane(&mut self, range: Range<u64>, plane: OwnerPlane) {
        self.write_raw_plane_inner(range, plane, true);
    }

    fn write_raw_plane_inner(&mut self, range: Range<u64>, plane: OwnerPlane, invalidate_words: bool) {
        if range.is_empty() {
            return;
        }
        let mut phase = Phase::begin(self.state.measure);
        // This is positive authority for every byte, not absence of a writer.
        // The accepted ledger stays borrowed for the entire cut. Any pending
        // overlap keeps the ordered overlay path, including Image producers.
        let retained = !self.state.pending.current.any_overlap(range.clone())
            && self.accepted.current.covers(&range, &plane);
        self.state.raw_work_wall_ns[0] += phase.lap();
        if invalidate_words {
            self.state.pending.words.invalidate(range.clone());
        }
        self.state.replicas.invalidate(&range, None);
        self.state.raw_work_wall_ns[1] += phase.lap();
        if retained {
            // Equal ownership does not establish equal content. Keep the write
            // to revoke exact CPU visibility at submission.
            self.state.pending.raw_writes.record(range);
            self.state.raw_plane_reuses += 1;
        } else {
            self.state.pending.current.set(range, plane);
            self.state.raw_plane_updates += 1;
        }
        self.state.raw_work_wall_ns[if retained { 2 } else { 3 }] += phase.lap();
    }

    pub(super) fn operation<'a, const AUDIT: bool>(
        &mut self,
        raw: Raw<'_>,
        raw_writes: &mut Vec<Range<u64>>,
        images: impl Iterator<Item = rows::Group<'a>> + Clone,
        predicate: bool,
        writers: Option<&replicas::WriterProof>,
        source_visits: &mut [u64; 4],
    ) -> Result<SealedCopies, BootFault> {
        let mut work = Copies::new(self.state.measure);
        raw_writes.clear();
        let mut bridge_groups_skipped = 0;
        let measure = self.state.measure;
        raw.visit(
            |bounds| {
                let possible = self.accepted.current.may_have_image(&bounds)
                    || self.state.pending.current.may_have_image(&bounds);
                if measure && !possible {
                    bridge_groups_skipped += 1;
                }
                possible
            },
            |bytes, bridge| {
                let span = bytes.address..bytes.address + bytes.size;
                if bytes.write {
                    raw_writes.push(span.clone());
                }
                // The condition may skip even a full overwrite. Acquire the old
                // image-backed bytes before the action publishes raw authority.
                // Native linking keeps this representation bridge outside the gate.
                if bridge && (bytes.read || (bytes.write && (!bytes.overwrite || predicate))) {
                    self.accepted.current.visit_images(
                        &self.state.pending.current,
                        span,
                        |part, image| {
                            work.raw(image, part);
                        },
                    );
                }
            },
        );
        self.state.raw_bridge_groups_skipped += bridge_groups_skipped;
        // The raw walk only nominates bridges into local scratch. Check the
        // first writer fault before any fallible acquisition or plane updates.
        if writers.is_some() {
            self.state.writer_proof_hits += 1;
        } else {
            self.state.writer_checks += 1;
            replicas::check_writers(
                raw_writes.iter().cloned(),
                images.clone().flat_map(rows::Group::writes),
            )?;
        }
        for group in images.clone() {
            if self.state.replicas.group_ready(group) {
                self.state.saved_probes += group.range_visits();
                self.state.read_group_hits += 1;
                self.state.read_group_rows += group.len();
                continue;
            }
            for access in group.all().filter(|a| a.read || predicate && a.write) {
                let image = &access.image;
                let (needed, whole) = match self.state.replicas.demand(image) {
                    replicas::Demand::Ready => {
                        self.state.saved_probes += image.geometry.ranges.len();
                        continue;
                    }
                    replicas::Demand::First => {
                        if self.state.measure {
                            self.state.first_image_reads += 1;
                        }
                        (image.geometry.ranges.as_slice(), true)
                    }
                    replicas::Demand::Full => {
                        if self.state.measure {
                            self.state.full_image_repairs += 1;
                        }
                        (image.geometry.ranges.as_slice(), true)
                    }
                    replicas::Demand::Partial(stale) => {
                        if self.state.measure {
                            let bytes = |runs: &[Range<u64>]| {
                                runs.iter().map(|r| r.end - r.start).sum::<u64>()
                            };
                            let changed = bytes(stale);
                            self.state.partial_image_repairs += 1;
                            self.state.partial_stale_bytes += changed;
                            self.state.partial_current_bytes +=
                                bytes(&image.geometry.ranges) - changed;
                        }
                        (stale, false)
                    }
                };
                work.acquire_image(image, !whole, |runs| {
                    if whole && let Some((prior, replica)) = self.direct_replica(image) {
                        if AUDIT {
                            source_visits[2] += image
                                .geometry
                                .ranges
                                .iter()
                                .map(|r| r.end - r.start)
                                .sum::<u64>();
                        }
                        return Some((prior.clone(), replica));
                    }
                    self.accepted.current.visible_ranges(
                        &self.state.pending.current,
                        needed,
                        |part, source| {
                            match source {
                                OwnerPlane::Image(prior)
                                    if prior.surface.identity() == image.surface.identity() =>
                                {
                                    return;
                                }
                                OwnerPlane::Mirrored(prior) if prior.matches(&image.surface) => {
                                    return;
                                }
                                OwnerPlane::Image(prior) => {
                                    runs.raw(prior, part.clone());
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
                            runs.image(part);
                        },
                    );
                    None
                });
            }
        }
        // Both transfer directions see the original operation cut. Publish
        // their replicas before applying the ordinary operation's writes.
        let work = work.seal(self);
        if self.state.measure {
            let (source, stored) = work.measured_ranges();
            self.state.mirror_source_ranges += source;
            self.state.mirror_stored_ranges += stored;
        }
        for span in work.raw_ranges() {
            self.state.pending.words.invalidate(span.clone());
        }
        for (image, spans, to_raw) in work.groups() {
            self.state.replicas.represented_elsewhere(spans, to_raw);
            if self.state.measure {
                self.state.mirror_ranges += spans.len();
            }
            if !to_raw {
                // Reading current raw bytes into an image does not replace
                // their authority. The image is admitted below after all copy
                // directions are planned. Actual writes still revoke replicas.
                if self.state.measure {
                    self.state.image_replica_copies += 1;
                    self.state.image_replica_ranges += spans.len();
                }
                continue;
            }
            let mirror = OwnerPlane::Mirrored(image.surface.downgrade());
            self.state.pending.current.set_disjoint(spans, mirror);
        }
        for group in images.clone() {
            if self.state.replicas.group_ready(group) {
                continue;
            }
            for access in group.all().filter(|a| a.read || a.write) {
                self.state.replicas.admit(&access.image);
            }
            if group.read_only() {
                if self.state.replicas.admit_group(group) {
                    self.state.read_groups_built += 1;
                } else {
                    self.state.read_group_declines += 1;
                }
            }
        }
        for range in raw_writes {
            self.write_raw_plane(range.clone(), OwnerPlane::Raw);
        }
        for access in images.flat_map(rows::Group::writes) {
            let retained = self.state.replicas.begin_write(&access.image);
            let bounds = replicas::bounds(&access.image);
            self.state.pending.words.invalidate(bounds.clone());
            if retained {
                // The same canonical producer can keep its byte ledger even
                // after another image took a read copy. begin_write revoked
                // any such copies at their actual intersection.
                self.state.producer_hits += 1;
                self.state.producer_ranges_saved += access.image.geometry.ranges.len();
                self.state
                    .pending
                    .image_writes
                    .record(&access.image.geometry);
            } else {
                self.state.producer_misses += 1;
                self.state.producer_ranges_written += access.image.geometry.ranges.len();
                let ranges = &access.image.geometry.ranges;
                self.state
                    .pending
                    .current
                    .set_disjoint(ranges, OwnerPlane::Image(Arc::new(access.image.clone())));
            }
        }
        Ok(work)
    }

    /// The anchor nominates a producer, but is not proof for the remaining
    /// runs. Either borrow its retained exact producer certificate or cover
    /// all requested bytes in the accepted+pending plane, including holes
    /// and partial overrides. The native receipt checks coordinate identity.
    fn direct_replica(&self, dst: &Image) -> Option<(&Arc<Image>, nvn::ImageReplica)> {
        let ranges = &dst.geometry.ranges;
        let first = ranges.first()?.start;
        let accepted = &self.accepted.current;
        let pending = &self.state.pending.current;
        let source = pending.at(first).or_else(|| accepted.at(first))?;
        let OwnerPlane::Image(src) = source else {
            return None;
        };
        let copy = nvn::ImageReplica::qualify(
            (
                &src.surface,
                &src.geometry.backing,
                src.geometry.region.as_ref().ok()?,
            ),
            (
                &dst.surface,
                &dst.geometry.backing,
                dst.geometry.region.as_ref().ok()?,
            ),
        )?;
        if !self.state.replicas.owns(src) {
            let mut owned = 0;
            accepted.visible_ranges(pending, ranges, |part, owner| {
                if owner == source {
                    owned += part.end - part.start;
                }
            });
            if owned != ranges.iter().map(|r| r.end - r.start).sum::<u64>() {
                return None;
            }
        }
        Some((src, copy))
    }
}

/// Aggregate only the real Raw service phases; no per-write trace records.
/// Clocks are off when frame tracing is disabled; values are wall durations.
struct Phase(Option<u64>);

impl Phase {
    fn begin(measure: bool) -> Self {
        Self(measure.then(platform::frame_trace::now_ns))
    }

    fn lap(&mut self) -> u64 {
        let Some(previous) = self.0 else { return 0 };
        let now = platform::frame_trace::now_ns();
        self.0 = Some(now);
        now.saturating_sub(previous)
    }
}
