//! One ordered alias/word cut, extended once per original programme.
use super::*;
mod encoding;

pub(in crate::graphics::guest_memory) struct AliasPrefix {
    state: CutState,
    initialized: bool,
    checked_linear: bool,
    dirty_cpu_ranges: Vec<Range<u64>>,
    encoding: encoding::Encoding,
    raw_writes: Vec<Range<u64>>,
    written_geometries: smallvec::SmallVec<[usize; 8]>,
}

#[derive(Default)]
struct Step {
    bridges: Vec<Bridge>,
    report_demands: Vec<nvn::PhysicalSlice>,
}

impl Aliases {
    pub(in crate::graphics::guest_memory) fn gated_preservation_has_image(
        &self,
        prefix: Option<&AliasPrefix>,
        range: Range<u64>,
    ) -> bool {
        let empty = Planes::default();
        let overlay = prefix.map_or(&empty, |prefix| &prefix.state.pending.current);
        let mut has_image = false;
        self.current
            .visit_images(overlay, range, |_, _| has_image = true);
        has_image
    }

    pub(in crate::graphics::guest_memory) fn prefix(
        &mut self,
        workers: Option<Arc<nvn::RecordingPool>>,
    ) -> AliasPrefix {
        AliasPrefix {
            state: CutState::default(),
            initialized: false,
            checked_linear: false,
            dirty_cpu_ranges: Vec::new(),
            encoding: encoding::Encoding::new(workers),
            raw_writes: Vec::new(),
            written_geometries: smallvec::SmallVec::new(),
        }
    }
}

impl AliasPrefix {
    pub(in crate::graphics::guest_memory) fn programs(&self) -> usize {
        self.encoding.logical
    }

    pub(in crate::graphics::guest_memory) fn has_waits(&self) -> bool {
        self.encoding.has_waits()
    }

    pub(in crate::graphics::guest_memory) fn pending_may_have_image(
        &self,
        range: &Range<u64>,
    ) -> bool {
        self.state.pending.current.may_have_image(range)
    }

    pub(in crate::graphics::guest_memory) fn replicas_overlap(
        &self,
        accepted: &Aliases,
        range: &Range<u64>,
    ) -> bool {
        let replicas = if self.initialized {
            &self.state.replicas
        } else {
            &accepted.replicas
        };
        replicas.overlaps(range)
    }

    pub(in crate::graphics::guest_memory) fn wait_before_suffix(
        &mut self,
        receipt: nvn::Submission,
    ) {
        self.encoding.wait_before_suffix(receipt);
    }

    pub(in crate::graphics::guest_memory) fn changes_event(&self, address: u64) -> bool {
        self.state.pending.words.changes_event(address)
    }

    pub(in crate::graphics::guest_memory) fn pending_event_value(
        &self,
        address: u64,
    ) -> Option<u32> {
        self.state.pending.words.pending_event_value(address)
    }

    fn begin(&mut self, accepted: &mut Aliases) {
        if !self.initialized {
            self.state.replicas = std::mem::take(&mut accepted.replicas);
            self.state.pending_writers = std::mem::take(&mut accepted.pending_writers);
            self.dirty_cpu_ranges = std::mem::take(&mut accepted.dirty_cpu_ranges);
            self.initialized = true;
        }
    }

    pub(in crate::graphics::guest_memory) fn seed(
        &mut self,
        accepted: &mut Aliases,
        seeds: &[SeedRange],
    ) {
        if seeds.is_empty() {
            return;
        }
        self.begin(accepted);
        Cut::new(accepted, &mut self.state).apply_cpu_seeds(seeds);
        for seed in seeds {
            self.dirty_cpu_ranges.push(seed.range.clone());
        }
    }

    /// The physical copy is an ordinary programme at this exact prefix position.
    /// Its logical byte proof is the original SeedRange, not a new unknown write.
    pub(in crate::graphics::guest_memory) fn push_seed(
        &mut self,
        accepted: &mut Aliases,
        program: nvn::Program,
        seeds: &[SeedRange],
    ) {
        self.seed(accepted, seeds);
        self.encoding.seed(program);
    }

    pub(in crate::graphics::guest_memory) fn preserves_gated_writes(
        &self,
        accepted: &Aliases,
        points: &AliasPoints,
    ) -> bool {
        let summary = points.raw_summary();
        if !summary.all_writers_proved {
            return false;
        }
        if summary.unique_write_geometries.is_empty() {
            return true;
        }
        let epoch = accepted.coverage_epoch.0;
        if summary.all_writers_covered_epoch.load(Ordering::Relaxed) == epoch {
            return true;
        }
        if summary
            .unique_write_geometries
            .iter()
            .all(|geom| geom.committed_coverage.load(Ordering::Relaxed) == epoch)
        {
            summary
                .all_writers_covered_epoch
                .store(epoch, Ordering::Relaxed);
            return true;
        }
        let replicas = if self.initialized {
            &self.state.replicas
        } else {
            &accepted.replicas
        };
        let mut all_committed = true;
        let ok = points.iter().all(|point| {
            let Some(writers) = &point.writers else {
                return false;
            };
            writers.images().iter().all(|image| {
                let coverage = &image.geometry.committed_coverage;
                if coverage.load(Ordering::Relaxed) == epoch {
                    return true;
                }
                if replicas.owns(image) {
                    if !self.initialized {
                        coverage.store(epoch, Ordering::Relaxed);
                    } else {
                        all_committed = false;
                    }
                    return true;
                }
                let mut committed = true;
                for range in &image.geometry.ranges {
                    for gap in accepted.current.gaps(range.clone()) {
                        committed = false;
                        if !self.state.pending.current.gaps(gap).is_empty() {
                            return false;
                        }
                    }
                }
                if committed {
                    coverage.store(epoch, Ordering::Relaxed);
                } else {
                    all_committed = false;
                }
                true
            })
        });
        if ok && all_committed {
            summary
                .all_writers_covered_epoch
                .store(epoch, Ordering::Relaxed);
        }
        ok
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::graphics::guest_memory) fn append_plan(
        &mut self,
        accepted: &mut Aliases,
        device: &mut nvn::Device,
        program: &nvn::Program,
        points: &AliasPoints,
        images: &mut LinkImages<'_>,
        loan: &mut WordLoan<'_>,
        report_demands: Vec<nvn::PhysicalSlice>,
        mut refresh: impl FnMut(
            &nvn::Device,
            &nvn::Surface,
            &Arc<super::super::LinearInput>,
            &mut Vec<(nvn::Surface, super::super::Refresh)>,
        ) -> Result<bool, BootFault>,
    ) -> Result<(), BootFault> {
        let summary = points.raw_summary();
        let points: &[AliasPoint] = points;
        self.begin(accepted);

        // Refresh live dynamic pitch-linear R8 glyph/text atlases once per batch
        // before recording command work so CPU-repainted glyphs stay current.
        let mut uploads = Vec::new();
        if !self.checked_linear {
            self.checked_linear = true;
            let linear_inputs = images.registry.entries()?.live_linear_inputs();
            for (surface, linear) in linear_inputs {
                let _ = refresh(device, &surface, &linear, &mut uploads)?;
            }
        }

        let has_newly_registered = images.registry.entries()?.has_newly_registered_direct();
        let has_direct_work = !self.state.pending_writers.is_empty()
            || !self.dirty_cpu_ranges.is_empty()
            || has_newly_registered;
        let writes_have_direct_overlap = !summary.unique_write_geometries.is_empty() && {
            let mut entries = images.registry.entries()?;
            summary.unique_write_effects.iter().any(|eff| {
                rows::Group::new(eff).writes().any(|access| {
                    entries.has_direct_overlap_for_writer(
                        images.pools,
                        access.image.surface.identity(),
                        &access.image.geometry.ranges,
                    )
                })
            })
        };
        let raw_writes_have_direct_overlap = summary.has_raw_writes
            && !summary.raw_write_spans.is_empty()
            && images.registry.entries()?.has_direct_overlap_for_ranges(
                images.pools,
                &summary.raw_write_spans,
                None,
            );

        let mut cut = Cut::new(accepted, &mut self.state);
        let mut program_raw_clean = {
            use std::sync::atomic::Ordering;
            let accepted_current = &cut.accepted.current;
            let pending_current = &cut.state.pending.current;
            if summary.raw_envelope.is_none() {
                true
            } else {
                let accepted_clean = if !accepted_current.has_any_images() {
                    true
                } else {
                    let acc_gen = accepted_current.image_insert_gen();
                    if acc_gen != 0 && summary.clean_accepted_gen.load(Ordering::Relaxed) == acc_gen
                    {
                        true
                    } else {
                        let clean = if !accepted_current
                            .image_chunks()
                            .intersects(&summary.raw_chunks)
                        {
                            true
                        } else if !planes::buckets_intersect(
                            summary.raw_buckets,
                            accepted_current.image_buckets(),
                        ) {
                            true
                        } else if summary.raw_pools_complete
                            && !accepted_current.has_unmapped_images()
                            && accepted_current.pools_have_no_live_images(&summary.raw_pools)
                        {
                            true
                        } else if summary.raw_spans_complete {
                            summary
                                .raw_spans
                                .iter()
                                .all(|span| !accepted_current.may_have_image(span))
                        } else {
                            summary
                                .raw_envelope
                                .as_ref()
                                .is_some_and(|env| !accepted_current.may_have_image(env))
                        };
                        if clean && acc_gen != 0 {
                            summary.clean_accepted_gen.store(acc_gen, Ordering::Relaxed);
                        }
                        clean
                    }
                };
                if !accepted_clean {
                    false
                } else if !pending_current.has_any_images() {
                    true
                } else if !pending_current
                    .image_chunks()
                    .intersects(&summary.raw_chunks)
                {
                    true
                } else if !planes::buckets_intersect(
                    summary.raw_buckets,
                    pending_current.image_buckets(),
                ) {
                    true
                } else if summary.raw_pools_complete
                    && !pending_current.has_unmapped_images()
                    && pending_current.pools_have_no_live_images(&summary.raw_pools)
                {
                    true
                } else if summary.raw_spans_complete {
                    summary
                        .raw_spans
                        .iter()
                        .all(|span| !pending_current.may_have_image(span))
                } else {
                    summary
                        .raw_envelope
                        .as_ref()
                        .is_some_and(|env| !pending_current.may_have_image(env))
                }
            }
        };

        let raw_writes_eligible = !summary.has_raw_writes || summary.raw_write_spans_complete;
        if !has_direct_work
            && !writes_have_direct_overlap
            && !raw_writes_have_direct_overlap
            && !program.predicates_image_writes()
            && raw_writes_eligible
            && !summary.has_cpu_image_inputs
            && !summary.has_raw_producers
            && summary.all_writers_proved
            && program_raw_clean
            && summary.intra_raw_image_disjoint
            && summary.intra_write_read_image_disjoint
        {
            use std::sync::atomic::Ordering;
            let reads_ready = if summary.unique_read_effects.is_empty() {
                true
            } else {
                let owner = cut.state.replicas.owner_identity();
                let epoch = cut.state.replicas.damage_epoch();
                if owner != 0
                    && summary.all_reads_ready_owner.load(Ordering::Relaxed) == owner
                    && summary.all_reads_ready_epoch.load(Ordering::Relaxed) == epoch
                {
                    true
                } else if summary
                    .unique_read_effects
                    .iter()
                    .all(|eff| cut.state.replicas.group_ready(rows::Group::new(eff)))
                {
                    if owner != 0 {
                        summary
                            .all_reads_ready_owner
                            .store(owner, Ordering::Relaxed);
                        summary
                            .all_reads_ready_epoch
                            .store(epoch, Ordering::Relaxed);
                    }
                    true
                } else {
                    false
                }
            };
            if reads_ready
                && summary.unique_write_effects.iter().all(|eff| {
                    cut.state
                        .replicas
                        .group_exclusive_ready(rows::Group::new(eff))
                })
            {
                if summary.has_raw_writes && !summary.raw_write_spans.is_empty() {
                    for range in &summary.raw_write_spans {
                        cut.write_raw_plane(range.clone(), OwnerPlane::Raw);
                    }
                    cut.state.words_gen = cut.state.words_gen.wrapping_add(1);
                }
                for geom in &summary.unique_write_geometries {
                    let geom_id = Arc::as_ptr(geom) as usize;
                    if !self.written_geometries.contains(&geom_id) {
                        self.written_geometries.push(geom_id);
                        cut.state.pending.image_writes.record(geom);
                    }
                }
                loan.finish_operation();
                if !uploads.is_empty() {
                    let upload = device
                        .compile_linkable(|r| {
                            for (image, row) in &uploads {
                                r.copy_buffer_to_texture(
                                    &row.pixels,
                                    image,
                                    row.region,
                                    row.pitch,
                                    0,
                                )?;
                            }
                            Ok(())
                        })
                        .map_err(fault)?;
                    self.encoding.seed(upload);
                }
                self.encoding.append(
                    device,
                    program,
                    Step {
                        bridges: Vec::new(),
                        report_demands,
                    },
                );
                return Ok(());
            }
        }

        let mut observed = smallvec::SmallVec::<[(u64, bool); 2]>::new();
        let result: Result<Step, BootFault> = (|| {
            let mut bridges = Vec::new();
            cut.state.reset_word_invalidations();

            // Flush newly registered direct-heap surfaces before the first op.
            if has_newly_registered && let Some(first_point) = points.first() {
                let mut sync_targets = Vec::new();
                {
                    let mut entries = images.registry.entries()?;
                    let newly = entries.take_newly_registered_direct();
                    for sid in newly {
                        sync_targets.extend(entries.direct_images_for_surface(images.pools, sid)?);
                    }
                }
                if !sync_targets.is_empty() {
                    cut.sync_direct_images(&sync_targets)?
                        .append(first_point.index, &mut bridges)?;
                }
            }

            let acc_gen = if cut.accepted.current.has_any_images() {
                cut.accepted.current.image_insert_gen()
            } else {
                0
            };
            let has_skipped_ops = program.predicates_image_writes()
                && points.iter().any(|p| program.op_is_skipped(p.index));
            let mut all_points_accepted_clean =
                !program_raw_clean && acc_gen != 0 && !has_skipped_ops;

            for point in points {
                if program.op_is_skipped(point.index) {
                    loan.finish_operation();
                    continue;
                }

                let physical = &program.access_points()[point.source_point].physical;
                let is_launch = physical.is_launch();

                // Flush CPU-flushed / GPU-raw-written ranges and finished image
                // writers only before shader launches (which can sample the
                // direct heap). Non-launch ops like inline Op::Copy/Op::Clear
                // never sample direct-heap TICs and must not split render passes.
                if is_launch
                    && (!self.dirty_cpu_ranges.is_empty() || !cut.state.pending_writers.is_empty())
                {
                    let mut sync_targets = Vec::new();
                    if !self.dirty_cpu_ranges.is_empty() {
                        let mut ranges = std::mem::take(&mut self.dirty_cpu_ranges);
                        writes::coalesce(&mut ranges);
                        let mut entries = images.registry.entries()?;
                        sync_targets.extend(entries.overlapping_direct_images(
                            images.pools,
                            &ranges,
                            None,
                        )?);
                    }
                    if !cut.state.pending_writers.is_empty() {
                        let mut still_active = Vec::new();
                        let mut to_flush = Vec::new();
                        for entry in cut.state.pending_writers.drain(..) {
                            if point.writes_geometry(entry.0, &entry.1) {
                                still_active.push(entry);
                            } else {
                                to_flush.push(entry);
                            }
                        }
                        cut.state.pending_writers = still_active;
                        if !to_flush.is_empty() {
                            let mut entries = images.registry.entries()?;
                            for (sid, geom) in &to_flush {
                                sync_targets.extend(entries.overlapping_direct_images_for_writer(
                                    images.pools,
                                    *sid,
                                    &geom.ranges,
                                )?);
                            }
                        }
                    }
                    if !sync_targets.is_empty() {
                        cut.sync_direct_images(&sync_targets)?
                            .append(point.index, &mut bridges)?;
                    }
                }
                let producer = summary
                    .has_raw_producers
                    .then(|| program.raw_producer(point.index))
                    .flatten();
                let event_value = producer.as_ref().and_then(|producer| {
                    cut.accepted
                        .words
                        .event_result(&cut.state.pending.words, loan, producer)
                });
                if let Some(nvn::RawProducer::Event { add, .. }) = &producer {
                    cut.state.pending.events[0] += 1;
                    cut.state.pending.events[1] += usize::from(*add);
                    cut.state.pending.events[2] += usize::from(event_value.is_some());
                }
                loan.finish_operation();
                let copies = cut.operation_with(
                    operation::Raw::Program(physical),
                    &mut self.raw_writes,
                    operation::Images::Point(point),
                    program.op_is_predicated(point.index),
                    point.writers.as_ref(),
                    Some(&mut self.written_geometries),
                    Some(summary),
                    &mut program_raw_clean,
                    |cpu| {
                        let id = cpu.surface.identity();
                        if let Some(&(_, current)) = observed.iter().find(|&&(old, _)| old == id) {
                            return Ok(current);
                        }
                        let current = refresh(device, &cpu.surface, &cpu.input, &mut uploads)?;
                        observed.push((id, current));
                        Ok(current)
                    },
                )?;
                if all_points_accepted_clean
                    && point.raw_envelope.is_some()
                    && point
                        .clean_accepted_gen
                        .load(std::sync::atomic::Ordering::Relaxed)
                        != acc_gen
                {
                    all_points_accepted_clean = false;
                }
                if let Some(producer) = producer {
                    if !self.raw_writes.is_empty() {
                        cut.state.clear_raw_write_mru();
                    }
                    for range in &self.raw_writes {
                        cut.state.pending.words.record(
                            &cut.accepted.words,
                            &producer,
                            range.clone(),
                            event_value,
                        );
                    }
                }
                copies.append(point.index, &mut bridges)?;

                // Queue any GPU raw writes that overlap a live direct-heap surface.
                if !self.raw_writes.is_empty()
                    && (!summary.raw_write_spans_complete || raw_writes_have_direct_overlap)
                    && images.registry.entries()?.has_direct_overlap_for_ranges(
                        images.pools,
                        &self.raw_writes,
                        None,
                    )
                {
                    self.dirty_cpu_ranges
                        .extend(self.raw_writes.iter().cloned());
                }

                // Queue any written image geometry that overlaps another live
                // direct-heap surface so aliases sync when this write ends.
                if writes_have_direct_overlap && let Some(effect) = &point.images {
                    let group = rows::Group::new(effect);
                    if !group.read_only() {
                        let mut entries_guard = None;
                        for access in group.writes() {
                            let sid = access.image.surface.identity();
                            if cut.state.pending_writers.iter().any(|(ps, pg)| {
                                *ps == sid && Arc::ptr_eq(pg, &access.image.geometry)
                            }) {
                                continue;
                            }
                            let entries = match entries_guard.as_mut() {
                                Some(guard) => guard,
                                None => entries_guard.insert(images.registry.entries()?),
                            };
                            if entries.has_direct_overlap_for_writer(
                                images.pools,
                                sid,
                                &access.image.geometry.ranges,
                            ) {
                                cut.state
                                    .pending_writers
                                    .push((sid, access.image.geometry.clone()));
                            }
                        }
                    }
                }
            }
            if all_points_accepted_clean {
                summary
                    .clean_accepted_gen
                    .store(acc_gen, std::sync::atomic::Ordering::Relaxed);
            }
            loan.finish_operation();
            Ok(Step {
                bridges,
                report_demands,
            })
        })();
        let step = result?;
        if !uploads.is_empty() {
            let upload = device
                .compile_linkable(|r| {
                    for (image, row) in &uploads {
                        r.copy_buffer_to_texture(&row.pixels, image, row.region, row.pitch, 0)?;
                    }
                    Ok(())
                })
                .map_err(fault)?;
            self.encoding.seed(upload);
        }
        self.encoding.append(device, program, step);
        Ok(())
    }

    pub(in crate::graphics::guest_memory) fn seal(
        self,
        device: &mut nvn::Device,
    ) -> Result<AliasBatch<nvn::BatchRecording>, BootFault> {
        let mut encoding = self.encoding;
        let programs = encoding.seal(device)?;
        let (pending, replicas, pending_writers, diag) = self.state.finish_with_diag();
        Ok(AliasBatch {
            programs,
            pending,
            replicas,
            pending_writers,
            dirty_cpu_ranges: self.dirty_cpu_ranges,
            bridges: encoding.count,
            bytes: encoding.bytes,
            direct: encoding.direct,
            diag,
        })
    }
}
