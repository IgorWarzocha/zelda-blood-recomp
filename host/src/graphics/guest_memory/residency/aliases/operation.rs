//! Apply one operation at its original byte-authority cut.
use super::*;

pub(super) enum Raw<'a> {
    Program(&'a nvn::PhysicalAccesses),
    Texels(&'a [nvn::PhysicalSlice]),
}

pub(super) enum Images<'a> {
    Point(&'a AliasPoint),
    Single(rows::Group<'a>),
}

impl Raw<'_> {
    fn visit(
        &self,
        accepted_gen: u64,
        accepted_buckets: [u64; 4],
        pending_buckets: [u64; 4],
        accepted_pools: Option<&[u32]>,
        pending_pools: Option<&[u32]>,
        accepted_may_bridge: impl FnMut(Range<u64>) -> bool,
        pending_may_bridge: impl FnMut(Range<u64>) -> bool,
        mut visit: impl FnMut(nvn::PhysicalAccess, bool),
    ) {
        match self {
            Self::Program(access) => access.visit_alias_rows(
                accepted_gen,
                accepted_buckets,
                pending_buckets,
                accepted_pools,
                pending_pools,
                accepted_may_bridge,
                pending_may_bridge,
                visit,
            ),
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
        if !seeds.is_empty() {
            self.state.clear_raw_write_mru();
        }
        for seed in seeds {
            self.write_raw_plane_inner(seed.range.clone(), OwnerPlane::CpuSeed, false);
            self.state.pending.words.seed(seed);
        }
    }

    pub(super) fn write_raw_plane(&mut self, range: Range<u64>, plane: OwnerPlane) {
        self.write_raw_plane_inner(range, plane, true);
    }

    fn write_raw_plane_inner(
        &mut self,
        range: Range<u64>,
        plane: OwnerPlane,
        invalidate_words: bool,
    ) {
        if range.is_empty() {
            return;
        }
        let is_raw = matches!(plane, OwnerPlane::Raw);
        let admit_gen = self.state.replicas.admit_gen();
        let rw_epoch = if is_raw && invalidate_words {
            let epoch = self.state.raw_write_epoch_for(admit_gen);
            let set_idx = (((range.start >> 12) ^ (range.start >> 21)) as usize) & 31;
            let set = &mut self.state.raw_write_cache[set_idx];
            if set[0].2 == epoch && set[0].0 <= range.start && range.end <= set[0].1 {
                return;
            }
            if set[1].2 == epoch && set[1].0 <= range.start && range.end <= set[1].1 {
                set.swap(0, 1);
                return;
            }
            let spans = &mut self.state.raw_write_spans;
            if spans[0].2 == epoch && spans[0].0 <= range.start && range.end <= spans[0].1 {
                return;
            }
            if spans[1].2 == epoch && spans[1].0 <= range.start && range.end <= spans[1].1 {
                spans.swap(0, 1);
                return;
            }
            epoch
        } else {
            if !is_raw {
                self.state.clear_raw_write_mru();
            }
            0
        };
        let pool_serial = self.accepted.pool_index.serial_for_range_cached(
            &mut self.state.last_pool,
            range.start,
            range.end,
        );
        // This is positive authority for every byte, not absence of a writer.
        // The accepted ledger stays borrowed for the entire cut. Any pending
        // overlap keeps the ordered overlay path, including Image producers,
        // unless `pending.current` already covers the exact range with `plane`.
        let (pending_overlap, already_in_pending) = if is_raw {
            match self
                .state
                .pending
                .current
                .probe_raw_overlap(pool_serial, &range)
            {
                planes::RawOverlap::Disjoint => (false, false),
                planes::RawOverlap::CoveredByRaw => (true, true),
                planes::RawOverlap::OverlapsOther => (true, false),
            }
        } else {
            let overlap = self.state.pending.current.any_overlap_fast(&range);
            let covered = overlap && self.state.pending.current.covers(&range, &plane);
            (overlap, covered)
        };
        let retained = if !pending_overlap {
            if is_raw {
                if pool_serial.is_some_and(|s| self.accepted.current.pool_covers_raw(s, &range)) {
                    true
                } else {
                    let slot_idx = (((range.start >> 12) ^ (range.start >> 21)) as usize) & 63;
                    let slot = self.state.accepted_raw_cache[slot_idx];
                    if slot.2 == 1 && slot.0 <= range.start && range.end <= slot.1 {
                        true
                    } else if (slot.2 == 2 && slot.0 <= range.start && range.end <= slot.1)
                        || (slot.2 == 3 && slot.0 == range.start && slot.1 == range.end)
                    {
                        false
                    } else if let Some(pos) = self
                        .state
                        .accepted_raw_spans
                        .iter()
                        .position(|&(lo, hi)| lo < hi && lo <= range.start && range.end <= hi)
                    {
                        if pos > 0 {
                            self.state.accepted_raw_spans.swap(0, pos);
                        }
                        true
                    } else if let Some(pos) = self
                        .state
                        .accepted_non_raw_spans
                        .iter()
                        .position(|&(lo, hi)| lo < hi && lo <= range.start && range.end <= hi)
                    {
                        if pos > 0 {
                            self.state.accepted_non_raw_spans.swap(0, pos);
                        }
                        false
                    } else {
                        let (lo, hi, tag) =
                            match self.accepted.current.at_covering_or_hole_fast(&range) {
                                super::super::intervals::CoveringSpan::Covered(
                                    span,
                                    OwnerPlane::Raw,
                                ) => (span.start, span.end, 1u8),
                                super::super::intervals::CoveringSpan::Covered(span, _)
                                | super::super::intervals::CoveringSpan::Hole(span) => {
                                    (span.start, span.end, 2u8)
                                }
                                super::super::intervals::CoveringSpan::Partial => {
                                    (range.start, range.end, 3u8)
                                }
                            };
                        self.state.accepted_raw_cache[slot_idx] = (lo, hi, tag);
                        if tag == 1 {
                            let spans = &mut self.state.accepted_raw_spans;
                            spans[3] = spans[2];
                            spans[2] = spans[1];
                            spans[1] = spans[0];
                            spans[0] = (lo, hi);
                        } else if tag == 2 && hi > lo {
                            let spans = &mut self.state.accepted_non_raw_spans;
                            spans[3] = spans[2];
                            spans[2] = spans[1];
                            spans[1] = spans[0];
                            spans[0] = (lo, hi);
                        }
                        tag == 1
                    }
                }
            } else {
                self.accepted.current.covers(&range, &plane)
            }
        } else {
            false
        };
        if invalidate_words {
            self.state.pending.words.invalidate(range.clone());
            self.state.record_word_invalidation(range.clone());
        }
        if pool_serial
            .is_none_or(|serial| self.state.replicas.pool_may_have_replicas(serial, &range))
        {
            self.state.replicas.invalidate(&range, None);
        }
        let rec_start = range.start;
        let rec_end = range.end;
        if already_in_pending {
            // `pending.current` already covers every byte with `plane`, so both
            // `host_visible` revocation and `accepted.current` commit already cover it.
        } else if retained {
            // Equal ownership does not establish equal content. Keep the write
            // to revoke exact CPU visibility at submission.
            self.state.pending.raw_writes.record(range);
        } else {
            self.state.pending.current.set_with_serial(
                range,
                plane,
                Some(pool_serial),
                &self.accepted.pool_index,
            );
        }
        if is_raw && invalidate_words {
            let set_idx = (((rec_start >> 12) ^ (rec_start >> 21)) as usize) & 31;
            let set = &mut self.state.raw_write_cache[set_idx];
            set[1] = set[0];
            set[0] = (rec_start, rec_end, rw_epoch);
            let spans = &mut self.state.raw_write_spans;
            if rec_end - rec_start >= 4096 || spans[0].2 != rw_epoch {
                spans[1] = spans[0];
                spans[0] = (rec_start, rec_end, rw_epoch);
            }
            self.state.raw_write_buckets = planes::buckets_or(
                self.state.raw_write_buckets,
                planes::range_buckets(rec_start, rec_end),
            );
        }
    }

    pub(super) fn operation<'a>(
        &mut self,
        raw: Raw<'_>,
        raw_writes: &mut Vec<Range<u64>>,
        images: Images<'a>,
        predicate: bool,
        writers: Option<&replicas::WriterProof>,
    ) -> Result<SealedCopies, BootFault> {
        let mut program_raw_clean = false;
        self.operation_with(
            raw,
            raw_writes,
            images,
            predicate,
            writers,
            None,
            None,
            &mut program_raw_clean,
            |_| Ok(false),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn operation_with<'a>(
        &mut self,
        raw: Raw<'_>,
        raw_writes: &mut Vec<Range<u64>>,
        images: Images<'a>,
        predicate: bool,
        writers: Option<&replicas::WriterProof>,
        mut written_geometries: Option<&mut smallvec::SmallVec<[usize; 8]>>,
        program_summary: Option<&points::ProgramRawSummary>,
        program_raw_clean: &mut bool,
        mut refresh: impl FnMut(&rows::CpuInput) -> Result<bool, BootFault>,
    ) -> Result<SealedCopies, BootFault> {
        let mut work = Copies::default();
        raw_writes.clear();
        if *program_raw_clean {
            let has_writes = match &images {
                Images::Point(point) => point.has_raw_writes,
                Images::Single(_) => matches!(raw, Raw::Program(_)),
            };
            if has_writes && let Raw::Program(program) = raw {
                for bytes in program.potential_writers() {
                    if bytes.size != 0 {
                        raw_writes.push(bytes.address..bytes.address + bytes.size);
                    }
                }
                coalesce_raw_writes(raw_writes);
            }
        } else {
            let accepted_has_images = self.accepted.current.has_any_images();
            let pending_has_images = self.state.pending.current.has_any_images();
            let accepted_gen = if accepted_has_images {
                self.accepted.current.image_insert_gen()
            } else {
                0
            };
            let (accepted_clean, pending_clean) = match &images {
                Images::Point(point) => {
                    if point.raw_envelope.is_none() {
                        (true, true)
                    } else {
                        let acc_clean = !accepted_has_images
                            || (accepted_gen != 0
                                && point
                                    .clean_accepted_gen
                                    .load(std::sync::atomic::Ordering::Relaxed)
                                    == accepted_gen)
                            || {
                                let clean = !self
                                    .accepted
                                    .current
                                    .image_chunks()
                                    .intersects(&point.raw_chunks)
                                    || !planes::buckets_intersect(
                                        point.raw_buckets,
                                        self.accepted.current.image_buckets(),
                                    )
                                    || (point.raw_pools_complete
                                        && !self.accepted.current.has_unmapped_images()
                                        && self
                                            .accepted
                                            .current
                                            .pools_have_no_live_images(&point.raw_pools))
                                    || point.raw_envelope.as_ref().is_some_and(|env| {
                                        !self.accepted.current.may_have_image(env)
                                    });
                                if clean && accepted_gen != 0 {
                                    point
                                        .clean_accepted_gen
                                        .store(accepted_gen, std::sync::atomic::Ordering::Relaxed);
                                }
                                clean
                            };
                        let pend_clean = !pending_has_images
                            || !self
                                .state
                                .pending
                                .current
                                .image_chunks()
                                .intersects(&point.raw_chunks)
                            || !planes::buckets_intersect(
                                point.raw_buckets,
                                self.state.pending.current.image_buckets(),
                            )
                            || (point.raw_pools_complete
                                && !self.state.pending.current.has_unmapped_images()
                                && self
                                    .state
                                    .pending
                                    .current
                                    .pools_have_no_live_images(&point.raw_pools))
                            || point
                                .raw_envelope
                                .as_ref()
                                .is_some_and(|env| !self.state.pending.current.may_have_image(env));
                        (acc_clean, pend_clean)
                    }
                }
                Images::Single(_) => (!accepted_has_images, !pending_has_images),
            };
            if accepted_clean && pending_clean {
                let has_writes = match &images {
                    Images::Point(point) => point.has_raw_writes,
                    Images::Single(_) => matches!(raw, Raw::Program(_)),
                };
                if has_writes && let Raw::Program(program) = raw {
                    for bytes in program.potential_writers() {
                        if bytes.size != 0 {
                            raw_writes.push(bytes.address..bytes.address + bytes.size);
                        }
                    }
                }
            } else {
                let accepted_current = &self.accepted.current;
                let state = &mut self.state;
                let pending_current = &state.pending.current;
                let visit_accepted_gen = if accepted_clean { 0 } else { accepted_gen };
                let accepted_buckets = if accepted_clean {
                    [0; 4]
                } else {
                    accepted_current.image_buckets()
                };
                let pending_buckets = if pending_clean {
                    [0; 4]
                } else {
                    pending_current.image_buckets()
                };
                let pending_gen = pending_current.image_insert_gen();
                if state.pending_gap_gen != pending_gen {
                    state.pending_gap_mru = [(0, 0); 8];
                    state.pending_gap_gen = pending_gen;
                }
                let pending_gap_mru = &mut state.pending_gap_mru;
                let accepted_gap_mru = &mut state.accepted_gap_mru;
                let accepted_pools = if accepted_clean {
                    Some(&[][..])
                } else {
                    accepted_current.exact_pool_live_images()
                };
                let pending_pools = if pending_clean {
                    Some(&[][..])
                } else {
                    pending_current.exact_pool_live_images()
                };
                let any_bridge_candidate = std::cell::Cell::new(false);
                raw.visit(
                    visit_accepted_gen,
                    accepted_buckets,
                    pending_buckets,
                    accepted_pools,
                    pending_pools,
                    |bounds| {
                        if accepted_clean {
                            return false;
                        }
                        if !accepted_current
                            .image_chunks()
                            .may_overlap_range(bounds.start, bounds.end)
                        {
                            return false;
                        }
                        if let Some(pos) = accepted_gap_mru
                            .iter()
                            .position(|&(lo, hi)| lo < hi && lo <= bounds.start && bounds.end <= hi)
                        {
                            if pos > 0 {
                                accepted_gap_mru.swap(0, pos);
                            }
                            return false;
                        }
                        if let Some(gap) = accepted_current.image_free_gap(&bounds) {
                            accepted_gap_mru.rotate_right(1);
                            accepted_gap_mru[0] = (gap.start, gap.end);
                            return false;
                        }
                        any_bridge_candidate.set(true);
                        true
                    },
                    |bounds| {
                        if pending_clean {
                            return false;
                        }
                        if !pending_current
                            .image_chunks()
                            .may_overlap_range(bounds.start, bounds.end)
                        {
                            return false;
                        }
                        if let Some(pos) = pending_gap_mru
                            .iter()
                            .position(|&(lo, hi)| lo < hi && lo <= bounds.start && bounds.end <= hi)
                        {
                            if pos > 0 {
                                pending_gap_mru.swap(0, pos);
                            }
                            return false;
                        }
                        if let Some(gap) = pending_current.image_free_gap(&bounds) {
                            pending_gap_mru.rotate_right(1);
                            pending_gap_mru[0] = (gap.start, gap.end);
                            return false;
                        }
                        any_bridge_candidate.set(true);
                        true
                    },
                    |bytes, bridge| {
                        let span = bytes.address..bytes.address + bytes.size;
                        if bytes.write && bytes.size != 0 {
                            raw_writes.push(span.clone());
                        }
                        if bridge {
                            any_bridge_candidate.set(true);
                        }
                        // The condition may skip even a full overwrite. Acquire the old
                        // image-backed bytes before the action publishes raw authority.
                        // Native linking keeps this representation bridge outside the gate.
                        if bridge
                            && (bytes.read || (bytes.write && (!bytes.overwrite || predicate)))
                        {
                            accepted_current.visit_images(pending_current, span, |part, image| {
                                work.raw(image, part);
                            });
                        }
                    },
                );
                if !accepted_clean
                    && !any_bridge_candidate.get()
                    && accepted_gen != 0
                    && let Images::Point(point) = &images
                {
                    point
                        .clean_accepted_gen
                        .store(accepted_gen, std::sync::atomic::Ordering::Relaxed);
                }
            }
            coalesce_raw_writes(raw_writes);
        }
        // A group_ready group is read-only and stays ready across work.seal()
        // and represented_elsewhere(). An exclusive-ready writer group already
        // owns every byte cleanly and has recorded its write in this prefix.
        let mut unready: smallvec::SmallVec<[rows::Group<'a>; 8]> = smallvec::SmallVec::new();
        let mut exclusive_skipped: smallvec::SmallVec<[rows::Group<'a>; 4]> =
            smallvec::SmallVec::new();
        let mut cpu_inputs = smallvec::SmallVec::<[&rows::CpuInput; 2]>::new();
        let allow_exclusive_skip = raw_writes.is_empty() || writers.is_some();
        match images {
            Images::Point(point) => {
                point.visit_groups(|group| {
                    cpu_inputs.extend(&group.effect.cpu_inputs);
                    if self.state.replicas.group_ready(group) {
                        return;
                    }
                    if allow_exclusive_skip && self.state.replicas.group_exclusive_ready(group) {
                        exclusive_skipped.push(group);
                        return;
                    }
                    unready.push(group);
                });
            }
            Images::Single(group) => {
                if !self.state.replicas.group_ready(group) {
                    if allow_exclusive_skip && self.state.replicas.group_exclusive_ready(group) {
                        exclusive_skipped.push(group);
                    } else {
                        unready.push(group);
                    }
                }
            }
        }
        // If any unready group also writes an image, check all writers together.
        if !exclusive_skipped.is_empty() && unready.iter().any(|g| !g.read_only()) {
            unready.extend(exclusive_skipped.drain(..));
        }
        // The raw walk only nominates bridges into local scratch. Check the
        // first writer fault before any fallible acquisition or plane updates.
        if writers.is_none() && !unready.is_empty() {
            replicas::check_writers(
                raw_writes.iter().cloned(),
                unready.iter().copied().flat_map(rows::Group::writes),
            )?;
        }
        let mut current_cpu = smallvec::SmallVec::<[u64; 2]>::new();
        for cpu in cpu_inputs {
            let id = cpu.surface.identity();
            if current_cpu.contains(&id) {
                continue;
            }
            // A retained writer may not change the plane. A bridge from a
            // prior GPU producer keeps GPU authority even if it made a mirror.
            let pending = &self.state.pending;
            let gpu_predecessor = pending.raw_writes.overlaps(&cpu.physical)
                || pending.image_writes.overlaps(&cpu.physical)
                || pending
                    .current
                    .overlaps(cpu.physical.clone())
                    .any(|(_, owner)| !matches!(owner, OwnerPlane::CpuSeed));
            if !gpu_predecessor && refresh(cpu)? {
                current_cpu.push(id);
            }
        }
        for &group in &unready {
            for access in group.all().filter(|a| a.read || predicate && a.write) {
                let image = &access.image;
                let (needed, whole) = match self.state.replicas.demand(image) {
                    replicas::Demand::Ready => continue,
                    replicas::Demand::First => {
                        if diag::active() {
                            self.state.diag.demand_first += 1;
                        }
                        (image.geometry.ranges.as_slice(), true)
                    }
                    replicas::Demand::Full => {
                        if diag::active() {
                            self.state.diag.demand_full += 1;
                        }
                        (image.geometry.ranges.as_slice(), true)
                    }
                    replicas::Demand::Partial(stale) => {
                        if diag::active() {
                            self.state.diag.demand_partial += 1;
                        }
                        (stale, false)
                    }
                };
                let mut reject = None;
                let mut bridged = false;
                work.acquire_image(image, !whole, |runs| {
                    // direct_replica proves one live Image producer owns every
                    // destination byte, not just the stale runs. Undamaged
                    // replica bytes then already equal that producer's bytes,
                    // so one whole-subresource copy also serves Partial demand
                    // without a raw export and DepthRepair.
                    match self.direct_replica(image) {
                        Ok((prior, replica)) => return Some((prior.clone(), replica)),
                        Err(reason) => {
                            if diag::active() {
                                reject = Some(reason);
                            }
                        }
                    }
                    self.accepted.current.visible_ranges(
                        &self.state.pending.current,
                        needed,
                        |part, source| {
                            match source {
                                // A raw seed was captured for a different
                                // consumer and can predate the current CPU image.
                                OwnerPlane::CpuSeed
                                    if current_cpu.contains(&image.surface.identity()) =>
                                {
                                    return;
                                }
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
                            bridged = true;
                            runs.image(part);
                        },
                    );
                    None
                });
                if bridged && diag::active() {
                    let dst_fmt = image.geometry.region.as_deref().ok().map(|r| r.vk_format());
                    let op_index = match &images {
                        Images::Point(point) => point.index,
                        Images::Single(_) => usize::MAX,
                    };
                    let group_len = group.all().count();
                    self.state
                        .diag
                        .record_op_bridge(op_index, false, 0, group_len, dst_fmt);
                    if let Some(reason) = reject {
                        self.state.diag.record_direct_reject(reason);
                        let src_fmt = image
                            .geometry
                            .ranges
                            .first()
                            .and_then(|r| {
                                self.state
                                    .pending
                                    .current
                                    .at(r.start)
                                    .or_else(|| self.accepted.current.at(r.start))
                            })
                            .and_then(|owner| match owner {
                                OwnerPlane::Image(src) => {
                                    src.geometry.region.as_deref().ok().map(|r| r.vk_format())
                                }
                                _ => None,
                            });
                        self.state
                            .diag
                            .record_direct_reject_pair(src_fmt, dst_fmt, reason);
                    }
                }
            }
        }
        // Both transfer directions see the original operation cut. Publish
        // their replicas before applying the ordinary operation's writes.
        let work = work.seal(self);
        if diag::active() {
            work.record_diag(&mut self.state.diag);
        }
        if work.is_empty() && unready.is_empty() && raw_writes.is_empty() {
            for group in exclusive_skipped {
                for access in group.writes() {
                    let geom_id = Arc::as_ptr(&access.image.geometry) as usize;
                    let should_record = match written_geometries.as_deref_mut() {
                        Some(written) if written.contains(&geom_id) => false,
                        Some(written) => {
                            written.push(geom_id);
                            true
                        }
                        None => true,
                    };
                    if should_record {
                        self.state
                            .pending
                            .image_writes
                            .record(&access.image.geometry);
                    }
                }
            }
            return Ok(work);
        }
        let mut words_mutated = false;
        let had_bridges = !work.is_empty();
        for (image, spans, to_raw) in work.groups() {
            if to_raw {
                self.state.pending.words.invalidate_disjoint(spans);
                words_mutated = true;
            }
            self.state.replicas.represented_elsewhere(spans, to_raw);
            if !to_raw {
                // Reading current raw bytes into an image does not replace
                // their authority. The image is admitted below after all copy
                // directions are planned. Actual writes still revoke replicas.
                continue;
            }
            let mirror = OwnerPlane::Mirrored(image.surface.downgrade());
            self.state.clear_raw_write_mru();
            self.state
                .pending
                .current
                .set_disjoint(spans, mirror, &self.accepted.pool_index);
        }
        // If a bridge in this operation downgraded an exclusive-ready group,
        // re-admit and re-apply its writes on the ordinary path; otherwise
        // record its geometry write once per batch so host_visible is revoked.
        if !exclusive_skipped.is_empty() {
            for group in exclusive_skipped {
                if had_bridges && !self.state.replicas.group_exclusive_ready(group) {
                    unready.push(group);
                } else {
                    for access in group.writes() {
                        let geom_id = Arc::as_ptr(&access.image.geometry) as usize;
                        let should_record = match written_geometries.as_deref_mut() {
                            Some(written) if written.contains(&geom_id) => false,
                            Some(written) => {
                                written.push(geom_id);
                                true
                            }
                            None => true,
                        };
                        if should_record {
                            self.state
                                .pending
                                .image_writes
                                .record(&access.image.geometry);
                        }
                    }
                }
            }
        }
        for &group in &unready {
            if self.state.replicas.group_ready(group) {
                continue;
            }
            for access in group.all().filter(|a| a.read || a.write) {
                let serial = access
                    .image
                    .geometry
                    .cpu
                    .as_ref()
                    .map(|(p, _)| p.serial)
                    .or_else(|| {
                        let first = access.image.geometry.ranges.first()?;
                        let last = access.image.geometry.ranges.last()?;
                        self.accepted
                            .pool_index
                            .serial_for_range(first.start, last.end)
                    });
                self.state.replicas.admit(&access.image, serial);
            }
            if group.read_only() {
                self.state.replicas.admit_group(group);
            }
        }
        if !raw_writes.is_empty() {
            words_mutated = true;
            for range in raw_writes.iter() {
                self.write_raw_plane(range.clone(), OwnerPlane::Raw);
            }
        }
        let mut seen_invalidations: smallvec::SmallVec<[Range<u64>; 4]> = smallvec::SmallVec::new();
        let mut seen_geometries: smallvec::SmallVec<[usize; 4]> = smallvec::SmallVec::new();
        for access in unready.iter().copied().flat_map(rows::Group::writes) {
            words_mutated = true;
            let retained = self.state.replicas.begin_write(&access.image);
            let bounds = replicas::bounds(&access.image);
            if !seen_invalidations
                .iter()
                .any(|r| r.start <= bounds.start && bounds.end <= r.end)
            {
                seen_invalidations.push(bounds.clone());
                self.state.pending.words.invalidate(bounds.clone());
                self.state.record_word_invalidation(bounds);
            }
            if retained {
                // The same canonical producer can keep its byte ledger even
                // after another image took a read copy. begin_write revoked
                // any such copies at their actual intersection.
                let geom_id = Arc::as_ptr(&access.image.geometry) as usize;
                let should_record = if let Some(written) = written_geometries.as_deref_mut() {
                    if written.contains(&geom_id) {
                        false
                    } else {
                        written.push(geom_id);
                        true
                    }
                } else if seen_geometries.contains(&geom_id) {
                    false
                } else {
                    seen_geometries.push(geom_id);
                    true
                };
                if should_record {
                    self.state
                        .pending
                        .image_writes
                        .record(&access.image.geometry);
                }
            } else {
                let ranges = &access.image.geometry.ranges;
                if *program_raw_clean && program_summary.is_none_or(|s| s.overlaps_any(ranges)) {
                    *program_raw_clean = false;
                }
                if let (Some(first), Some(last)) = (ranges.first(), ranges.last())
                    && planes::buckets_intersect(
                        self.state.raw_write_buckets,
                        planes::range_buckets(first.start, last.end),
                    )
                {
                    self.state.clear_raw_write_mru();
                }
                self.state.pending.current.set_disjoint(
                    ranges,
                    OwnerPlane::Image(Arc::new(access.image.clone())),
                    &self.accepted.pool_index,
                );
            }
        }
        for &group in &unready {
            if !group.read_only() {
                self.state.replicas.admit_exclusive_group(group);
            }
        }
        if words_mutated {
            self.state.words_gen = self.state.words_gen.wrapping_add(1);
        }
        Ok(work)
    }

    /// Synchronize live direct-heap-registered surfaces from any overlapping
    /// authoritative image/raw/CPU producer in the current alias plane.
    pub(super) fn sync_direct_images(
        &mut self,
        targets: &[Image],
    ) -> Result<SealedCopies, BootFault> {
        let mut work = Copies::default();
        let mut synced = smallvec::SmallVec::<[usize; 4]>::new();
        for (idx, image) in targets.iter().enumerate() {
            let (needed, whole) = match self.state.replicas.demand(image) {
                replicas::Demand::Ready => continue,
                replicas::Demand::First | replicas::Demand::Full => {
                    (image.geometry.ranges.as_slice(), true)
                }
                replicas::Demand::Partial(stale) => (stale, false),
            };
            let mut bridged = false;
            work.acquire_image(image, !whole, |runs| {
                if let Ok((prior, replica)) = self.direct_replica(image) {
                    bridged = true;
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
                        bridged = true;
                        runs.image(part);
                    },
                );
                None
            });
            if bridged {
                synced.push(idx);
            }
        }
        let work = work.seal(self);
        if work.is_empty() {
            return Ok(work);
        }
        if diag::active() {
            work.record_diag(&mut self.state.diag);
        }
        for (image, spans, to_raw) in work.groups() {
            if to_raw {
                self.state.pending.words.invalidate_disjoint(spans);
            }
            self.state.replicas.represented_elsewhere(spans, to_raw);
            if !to_raw {
                continue;
            }
            let mirror = OwnerPlane::Mirrored(image.surface.downgrade());
            self.state.clear_raw_write_mru();
            self.state
                .pending
                .current
                .set_disjoint(spans, mirror, &self.accepted.pool_index);
        }
        for idx in synced {
            let image = &targets[idx];
            let serial = image
                .geometry
                .cpu
                .as_ref()
                .map(|(p, _)| p.serial)
                .or_else(|| {
                    let first = image.geometry.ranges.first()?;
                    let last = image.geometry.ranges.last()?;
                    self.accepted
                        .pool_index
                        .serial_for_range(first.start, last.end)
                });
            self.state.replicas.admit(image, serial);
        }
        Ok(work)
    }

    /// The anchor nominates a producer, but is not proof for the remaining
    /// runs. Either borrow its retained exact producer certificate or cover
    /// all requested bytes in the accepted+pending plane, including holes
    /// and partial overrides. The native receipt checks coordinate identity.
    fn direct_replica(
        &self,
        dst: &Image,
    ) -> Result<(&Arc<Image>, nvn::ImageReplica), diag::DirectReject> {
        let ranges = &dst.geometry.ranges;
        let Some(first) = ranges.first().map(|r| r.start) else {
            return Err(diag::DirectReject::Other);
        };
        let accepted = &self.accepted.current;
        let pending = &self.state.pending.current;
        let Some(source) = pending.at(first).or_else(|| accepted.at(first)) else {
            return Err(diag::DirectReject::NotImage);
        };
        let OwnerPlane::Image(src) = source else {
            return Err(diag::DirectReject::NotImage);
        };
        let (Ok(src_region), Ok(dst_region)) = (
            src.geometry.region.as_deref(),
            dst.geometry.region.as_deref(),
        ) else {
            return Err(diag::DirectReject::Other);
        };
        let copy = match nvn::ImageReplica::qualify_checked(
            (&src.surface, &src.geometry.backing, src_region),
            (&dst.surface, &dst.geometry.backing, dst_region),
        ) {
            Ok(copy) => copy,
            Err(reason) => {
                return Err(match reason {
                    "format" => diag::DirectReject::Format,
                    "addr" => diag::DirectReject::Addr,
                    "layout" => diag::DirectReject::Layout,
                    "kind" => diag::DirectReject::Kind,
                    "aspect" => diag::DirectReject::Aspect,
                    _ => diag::DirectReject::Other,
                });
            }
        };
        if !self.state.replicas.owns(src) {
            let mut owned = 0;
            accepted.visible_ranges(pending, ranges, |part, owner| {
                if owner == source {
                    owned += part.end - part.start;
                }
            });
            if owned != ranges.iter().map(|r| r.end - r.start).sum::<u64>() {
                return Err(diag::DirectReject::Coverage);
            }
        }
        Ok((src, copy))
    }
}

fn coalesce_raw_writes(ranges: &mut Vec<Range<u64>>) {
    if ranges.len() <= 1 {
        return;
    }
    let mut sorted = true;
    let mut disjoint = true;
    for i in 1..ranges.len() {
        let prev = &ranges[i - 1];
        let curr = &ranges[i];
        if curr.start < prev.start {
            sorted = false;
            break;
        }
        if curr.start <= prev.end {
            disjoint = false;
        }
    }
    if sorted && disjoint {
        return;
    }
    if !sorted {
        ranges.sort_unstable_by_key(|r| r.start);
    }
    let mut out = 0usize;
    for i in 1..ranges.len() {
        let next = ranges[i].clone();
        if next.start <= ranges[out].end {
            ranges[out].end = ranges[out].end.max(next.end);
        } else {
            out += 1;
            ranges[out] = next;
        }
    }
    ranges.truncate(out + 1);
}
