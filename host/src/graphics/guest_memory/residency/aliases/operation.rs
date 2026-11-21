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
        self.pending.words.invalidate(range.clone());
        self.pending.replicas.invalidate(&range, None);
        if retained {
            // Equal ownership does not establish equal content. Keep the write
            // for CPU visibility and observed-result refresh at submission.
            self.pending.raw_writes.record(range);
            self.raw_plane_reuses += 1;
        } else {
            self.pending.current.set(range, plane);
            self.raw_plane_updates += 1;
        }
    }

    pub(super) fn operation<'a, const AUDIT: bool>(
        &mut self,
        raw: &[nvn::PhysicalAccess],
        images: impl Iterator<Item = &'a Access> + Clone,
        writers: Option<&replicas::WriterProof>,
        source_visits: &mut [u64; 4],
    ) -> Result<Copies, BootFault> {
        let mut work = Copies::default();
        if writers.is_some() {
            self.writer_proof_hits += 1;
        } else {
            self.writer_checks += 1;
            replicas::check_writers(raw, images.clone())?;
        }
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
            if let Some(start) = spans.iter().map(|s| s.start).min() {
                let end = spans.iter().map(|s| s.end).max().unwrap();
                self.pending.replicas.mirrored(&(start..end));
            }
            for span in spans {
                self.pending.current.set(span.clone(), mirror.clone());
            }
        }
        for access in images.clone().filter(|a| a.read || a.write) {
            self.pending.replicas.admit(&access.image);
        }
        for bytes in raw.iter().filter(|bytes| bytes.write) {
            let range = bytes.address..bytes.address + bytes.size;
            self.write_raw_plane(range, OwnerPlane::Raw);
        }
        for access in images.filter(|a| a.write) {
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
                let (removed, inserted) = self
                    .pending
                    .current
                    .set_disjoint(ranges, OwnerPlane::Image(access.image.clone()));
                self.authority_splice_calls += usize::from(ranges.len() > 1);
                self.authority_splice_removed += removed;
                self.authority_splice_inserted += inserted;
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
