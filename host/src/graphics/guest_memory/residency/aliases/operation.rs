//! Apply one operation at its original byte-authority cut.
use super::*;

impl Cut<'_> {
    pub fn finish(mut self) -> Pending {
        self.state.pending.raw_writes.seal();
        self.state.pending
    }

    pub(super) fn apply_cpu_seeds(&mut self, seeds: &[SeedRange]) {
        for seed in seeds {
            self.write_raw_plane(seed.range.clone(), OwnerPlane::CpuSeed);
            self.state.pending.words.seed(seed);
        }
    }

    fn write_raw_plane(&mut self, range: Range<u64>, plane: OwnerPlane) {
        if range.is_empty() {
            return;
        }
        let mut phase = Phase::begin();
        // This is positive authority for every byte, not absence of a writer.
        // The accepted ledger stays borrowed for the entire cut. Any pending
        // overlap keeps the ordered overlay path, including Image producers.
        let retained = self.accepted.current.covers(&range, &plane)
            && self
                .state
                .pending
                .current
                .overlaps(range.clone())
                .next()
                .is_none();
        self.state.raw_work_wall_ns[0] += phase.lap();
        self.state.pending.words.invalidate(range.clone());
        self.state.pending.replicas.invalidate(&range, None);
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
        raw: impl Iterator<Item = nvn::PhysicalAccess>,
        raw_writes: impl Iterator<Item = nvn::PhysicalAccess> + Clone,
        images: impl Iterator<Item = rows::Group<'a>> + Clone,
        predicate: bool,
        writers: Option<&replicas::WriterProof>,
        source_visits: &mut [u64; 4],
    ) -> Result<SealedCopies, BootFault> {
        let mut work = Copies::default();
        if writers.is_some() {
            self.state.writer_proof_hits += 1;
        } else {
            self.state.writer_checks += 1;
            replicas::check_writers(
                raw_writes.clone(),
                images.clone().flat_map(rows::Group::writes),
            )?;
        }
        for bytes in raw {
            let span = bytes.address..bytes.address + bytes.size;
            // The condition may skip even a full overwrite. Acquire the old
            // image-backed bytes before the action publishes raw authority.
            // Native linking keeps this representation bridge outside the gate.
            if bytes.read || (bytes.write && (!bytes.overwrite || predicate)) {
                self.accepted.current.visit_images(
                    &self.state.pending.current,
                    span,
                    |part, image| {
                        work.raw(image, part);
                    },
                );
            }
        }
        for group in images.clone() {
            if self.state.pending.replicas.group_ready(group) {
                self.state.saved_probes += group.range_visits();
                self.state.read_group_hits += 1;
                self.state.read_group_rows += group.len();
                continue;
            }
            for access in group.all().filter(|a| a.read || predicate && a.write) {
                let image = &access.image;
                if self.state.pending.replicas.has(image) {
                    self.state.saved_probes += image.geometry.ranges.len();
                    continue;
                }
                if let Some((prior, replica)) = self.direct_replica(image) {
                    if AUDIT {
                        source_visits[2] += image
                            .geometry
                            .ranges
                            .iter()
                            .map(|r| r.end - r.start)
                            .sum::<u64>();
                    }
                    work.direct(prior, image, replica);
                    continue;
                }
                self.accepted.current.visible_ranges(
                    &self.state.pending.current,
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
                                work.raw(prior, part.clone());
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
                        work.image(image, part);
                    },
                );
            }
        }
        // Both transfer directions see the original operation cut. Publish
        // their replicas before applying the ordinary operation's writes.
        let work = self.publish_copies(work);
        for group in images.clone() {
            if self.state.pending.replicas.group_ready(group) {
                continue;
            }
            for access in group.all().filter(|a| a.read || a.write) {
                self.state.pending.replicas.admit(&access.image);
            }
            if group.read_only() {
                if self.state.pending.replicas.admit_group(group) {
                    self.state.read_groups_built += 1;
                } else {
                    self.state.read_group_declines += 1;
                }
            }
        }
        for bytes in raw_writes {
            let range = bytes.address..bytes.address + bytes.size;
            self.write_raw_plane(range, OwnerPlane::Raw);
        }
        for access in images.flat_map(rows::Group::writes) {
            let retained = self.state.pending.replicas.owns(&access.image);
            let bounds = replicas::bounds(&access.image);
            self.state.pending.words.invalidate(bounds.clone());
            if retained {
                // Foreign reads first acquire a representation, revoking
                // this exact producer proof. Raw writes revoke it too. Other-surface
                // writers cannot overlap by the preceding writer proof, and
                // same-surface views observe the same write. No replica of the
                // written bytes can have become stale while this proof holds.
                self.state.producer_hits += 1;
                self.state.producer_ranges_saved += access.image.geometry.ranges.len();
                self.state
                    .pending
                    .image_writes
                    .record(&access.image.geometry);
            } else {
                self.state.pending.replicas.invalidate_image(&access.image);
                self.state.producer_misses += 1;
                self.state.producer_ranges_written += access.image.geometry.ranges.len();
                let ranges = &access.image.geometry.ranges;
                let splice = self
                    .state
                    .pending
                    .current
                    .set_disjoint(ranges, OwnerPlane::Image(Arc::new(access.image.clone())));
                self.state.authority_splice_calls += usize::from(ranges.len() > 1);
                self.state.authority_splice_removed += splice.removed;
                self.state.authority_splice_inserted += splice.inserted;
                self.state.authority_splice_retained += splice.retained;
                self.state.pending.replicas.produced(&access.image);
            }
        }
        Ok(work)
    }

    pub(super) fn publish_copies(&mut self, work: Copies) -> SealedCopies {
        let work = work.seal();
        self.state.mirror_source_ranges += work.source_ranges();
        for span in work.raw_ranges() {
            self.state.pending.words.invalidate(span.clone());
        }
        for (image, spans, to_raw) in work.groups() {
            self.state.pending.replicas.represented_elsewhere(spans);
            self.state.mirror_ranges += spans.len();
            if !to_raw {
                // Reading current raw bytes into an image does not replace
                // their authority. The image is admitted below after all copy
                // directions are planned. Actual writes still revoke replicas.
                self.state.image_replica_copies += 1;
                self.state.image_replica_ranges += spans.len();
                continue;
            }
            let mirror = OwnerPlane::Mirrored(image.surface.downgrade());
            let splice = self.state.pending.current.set_disjoint(spans, mirror);
            self.state.mirror_splice_calls += usize::from(spans.len() > 1);
            self.state.mirror_splice_removed += splice.removed;
            self.state.mirror_splice_inserted += splice.inserted;
            self.state.mirror_splice_retained += splice.retained;
        }
        work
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
        if !self.state.pending.replicas.owns(src) {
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
    fn begin() -> Self {
        Self(platform::frame_trace::configured().then(platform::frame_trace::now_ns))
    }

    fn lap(&mut self) -> u64 {
        let Some(previous) = self.0 else { return 0 };
        let now = platform::frame_trace::now_ns();
        self.0 = Some(now);
        now.saturating_sub(previous)
    }
}
