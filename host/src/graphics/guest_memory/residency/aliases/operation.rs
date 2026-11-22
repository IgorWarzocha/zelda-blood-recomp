//! Apply one operation at its original byte-authority cut.
use super::*;

impl Cut<'_> {
    pub fn finish(mut self) -> Pending {
        self.pending.raw_writes.seal();
        self.pending
    }

    pub(super) fn apply_cpu_seeds(&mut self, seeds: &[SeedRange]) {
        for seed in seeds {
            self.write_raw_plane(seed.range.clone(), OwnerPlane::CpuSeed);
            self.pending.words.seed(seed);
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
                .pending
                .current
                .overlaps(range.clone())
                .next()
                .is_none();
        self.raw_work_wall_ns[0] += phase.lap();
        self.pending.words.invalidate(range.clone());
        self.pending.replicas.invalidate(&range, None);
        self.raw_work_wall_ns[1] += phase.lap();
        if retained {
            // Equal ownership does not establish equal content. Keep the write
            // for CPU visibility and observed-result refresh at submission.
            self.pending.raw_writes.record(range);
            self.raw_plane_reuses += 1;
        } else {
            self.pending.current.set(range, plane);
            self.raw_plane_updates += 1;
        }
        self.raw_work_wall_ns[if retained { 2 } else { 3 }] += phase.lap();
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
            self.writer_proof_hits += 1;
        } else {
            self.writer_checks += 1;
            replicas::check_writers(
                raw_writes.clone(),
                images.clone().flat_map(rows::Group::all),
            )?;
        }
        for bytes in raw {
            let span = bytes.address..bytes.address + bytes.size;
            if bytes.read || (bytes.write && !bytes.overwrite) {
                self.visit(span, |part, source| {
                    if let OwnerPlane::Image(image) = source {
                        work.raw(image, part);
                    }
                });
            }
        }
        for group in images.clone() {
            if self.pending.replicas.group_ready(group) {
                self.saved_probes += group.range_visits();
                self.read_group_hits += 1;
                self.read_group_rows += group.len();
                continue;
            }
            for access in group.all().filter(|a| a.read || predicate && a.write) {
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
        let work = work.seal();
        self.mirror_source_ranges += work.source_ranges();
        for span in work.raw_ranges() {
            self.pending.words.invalidate(span.clone());
        }
        for (image, spans, to_raw) in work.groups() {
            let bounds = spans.first().unwrap().start..spans.last().unwrap().end;
            self.pending.replicas.mirrored(&bounds);
            self.mirror_ranges += spans.len();
            if !to_raw {
                // Reading current raw bytes into an image does not replace
                // their authority. The image is admitted below after all copy
                // directions are planned. Actual writes still revoke replicas.
                self.image_replica_copies += 1;
                self.image_replica_ranges += spans.len();
                continue;
            }
            let mirror = OwnerPlane::Mirrored(image.surface.downgrade());
            let splice = self.pending.current.set_disjoint(spans, mirror);
            self.mirror_splice_calls += usize::from(spans.len() > 1);
            self.mirror_splice_removed += splice.removed;
            self.mirror_splice_inserted += splice.inserted;
            self.mirror_splice_retained += splice.retained;
        }
        for group in images.clone() {
            if self.pending.replicas.group_ready(group) {
                continue;
            }
            for access in group.all().filter(|a| a.read || a.write) {
                self.pending.replicas.admit(&access.image);
            }
            if group.read_only() {
                if self.pending.replicas.admit_group(group) {
                    self.read_groups_built += 1;
                } else {
                    self.read_group_declines += 1;
                }
            }
        }
        for bytes in raw_writes {
            let range = bytes.address..bytes.address + bytes.size;
            self.write_raw_plane(range, OwnerPlane::Raw);
        }
        for access in images.flat_map(rows::Group::writes) {
            let retained = self.pending.replicas.owns(&access.image);
            let bounds = replicas::bounds(&access.image);
            self.pending.words.invalidate(bounds.clone());
            if retained {
                // Foreign reads first mirror their bytes, revoking this exact
                // producer proof. Raw writes revoke it too. Other-surface
                // writers cannot overlap by the preceding writer proof, and
                // same-surface views observe the same write. No replica of the
                // written bytes can have become stale while this proof holds.
                self.producer_hits += 1;
                self.producer_ranges_saved += access.image.geometry.ranges.len();
                self.pending.image_writes.record(&access.image.geometry);
            } else {
                self.pending
                    .replicas
                    .invalidate(&bounds, Some(&access.image));
                self.producer_misses += 1;
                self.producer_ranges_written += access.image.geometry.ranges.len();
                let ranges = &access.image.geometry.ranges;
                let splice = self
                    .pending
                    .current
                    .set_disjoint(ranges, OwnerPlane::Image(access.image.clone()));
                self.authority_splice_calls += usize::from(ranges.len() > 1);
                self.authority_splice_removed += splice.removed;
                self.authority_splice_inserted += splice.inserted;
                self.authority_splice_retained += splice.retained;
                self.pending.replicas.produced(&access.image);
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
