//! One ordered alias/word cut, extended once per original programme.
use super::*;
use selection::Prepared;
mod encoding;

pub(in crate::graphics::guest_memory) struct AliasPrefix {
    state: CutState,
    initialized: bool,
    encoding: encoding::Encoding,
    raw_writes: Vec<Range<u64>>,
    selected_scratch: Vec<Option<Vec<usize>>>,
    written_geometries: smallvec::SmallVec<[usize; 8]>,
    word_cache: selection::WordCache,
    strided_cache: selection::StridedCache,
}

#[derive(Default)]
struct Step {
    bridges: Vec<Bridge>,
    launches: Vec<nvn::LaunchMaterials>,
    report_demands: Vec<nvn::PhysicalSlice>,
}

pub(in crate::graphics::guest_memory) struct Choices {
    source: u64,
    points: Vec<Option<Prepared>>,
    launches: Vec<nvn::LaunchMaterials>,
    from_preselected: bool,
}

impl Choices {
    pub(in crate::graphics::guest_memory) fn launches(&self) -> &[nvn::LaunchMaterials] {
        &self.launches
    }

    pub(in crate::graphics::guest_memory) fn uses_cpu_images(&self, points: &AliasPoints) -> bool {
        if self.from_preselected {
            return points.raw_summary().has_cpu_image_inputs;
        }
        points.iter().zip(&self.points).any(|(point, selected)| {
            let mut used = false;
            point.visit_groups(selected.as_ref(), |group| {
                used |= !group.effect.cpu_inputs.is_empty();
            });
            used
        })
    }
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
            encoding: encoding::Encoding::new(workers),
            raw_writes: Vec::new(),
            selected_scratch: Vec::new(),
            written_geometries: smallvec::SmallVec::new(),
            word_cache: selection::WordCache::default(),
            strided_cache: selection::StridedCache::default(),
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

    /// Optional selection is read-only with respect to the ordered body effects.
    /// A writer anywhere in this original body denies a pre-body selector proof.
    /// A missing selection may only borrow an existing complete product.
    pub(in crate::graphics::guest_memory) fn select_ready(
        &mut self,
        accepted: &Aliases,
        device: &mut nvn::Device,
        program: &nvn::Program,
        points: &AliasPoints,
        images: &mut LinkImages<'_>,
        loan: &mut WordLoan<'_>,
    ) -> Result<Result<Choices, &'static str>, BootFault> {
        let summary = points.raw_summary();
        let mut chosen = Choices {
            source: program.lifetime_key().0,
            points: Vec::with_capacity(points.len()),
            launches: Vec::new(),
            from_preselected: false,
        };
        if !summary.has_any_selection {
            loan.finish_operation();
            chosen.points.resize_with(points.len(), || None);
            chosen.from_preselected = true;
            return Ok(Ok(chosen));
        }
        let mut cut = Cut::new(accepted, &mut self.state);
        // Whole-chunk O(1) preselected fast path: validate deduplicated selector
        // words and strided ranges once across the entire program.
        if summary.all_selections_preselected
            && cut.validate_summary_preselected(summary, images, loan)
        {
            let mut fast_points: Vec<Option<Prepared>> = Vec::with_capacity(points.len());
            let mut fast_launches: Vec<nvn::LaunchMaterials> =
                Vec::with_capacity(summary.preselected_binding_points.len());
            let mut ok = true;
            for point in points.iter() {
                if !point.selection {
                    fast_points.push(None);
                } else if let Some(mut pre) = point.take_preselected_prepared(images) {
                    if !pre.bindings.is_empty() {
                        fast_launches.push(nvn::LaunchMaterials {
                            at: point.index,
                            bindings: std::mem::take(&mut pre.bindings),
                        });
                    }
                    fast_points.push(Some(pre));
                } else {
                    ok = false;
                    break;
                }
            }
            if ok {
                loan.finish_operation();
                chosen.points = fast_points;
                chosen.launches = fast_launches;
                chosen.from_preselected = true;
                return Ok(Ok(chosen));
            }
        }
        self.word_cache.clear();
        self.strided_cache.clear();
        // Fast path: reuse worker-preselected static CPU selectors when every
        // selector word/range is disjoint from GPU writers and unchanged.
        let mut pre_prepared: Vec<Option<Prepared>> = Vec::with_capacity(points.len());
        let mut any_miss = false;
        for point in points.iter() {
            if !point.selection {
                pre_prepared.push(None);
            } else if let Some(pre) =
                cut.try_take_preselected(point, images, loan, &mut self.word_cache, true)
            {
                pre_prepared.push(Some(pre));
            } else {
                pre_prepared.push(None);
                any_miss = true;
            }
        }
        if !any_miss {
            loan.finish_operation();
            for (point, mut prepared) in points.iter().zip(pre_prepared) {
                if let Some(prepared) = &mut prepared
                    && !prepared.bindings.is_empty()
                {
                    chosen.launches.push(nvn::LaunchMaterials {
                        at: point.index,
                        bindings: std::mem::take(&mut prepared.bindings),
                    });
                }
                chosen.points.push(prepared);
            }
            chosen.from_preselected = summary.all_selections_preselected;
            return Ok(Ok(chosen));
        }
        // The gate has not executed the body and denies every selector
        // overlap with its possible writers. Consume the actual choices
        // directly under the original loan, no predictive selector replay.
        let mut select = |(point, already): (&AliasPoint, &Option<Prepared>)| {
            if already.is_some() {
                return None;
            }
            cut.select_blocked(
                point,
                loan,
                |start, end| {
                    program.writes_raw(start, end)
                        || points.image_writers().blocks_range(start, end)
                },
                &mut self.word_cache,
                &mut self.strided_cache,
            )
        };
        let multiple: Vec<_> = points.iter().zip(&pre_prepared).map(&mut select).collect();
        loan.finish_operation();
        for ((point, existing), slots) in points.iter().zip(pre_prepared).zip(multiple) {
            let mut prepared = if let Some(prepared) = existing {
                Some(prepared)
            } else if let Some(slots) = slots {
                match point.link_ready(slots, device, images)? {
                    Ok(prepared) => Some(prepared),
                    Err(reason) => return Ok(Err(reason)),
                }
            } else {
                None
            };
            if let Some(prepared) = &mut prepared
                && !prepared.bindings.is_empty()
            {
                chosen.launches.push(nvn::LaunchMaterials {
                    at: point.index,
                    bindings: std::mem::take(&mut prepared.bindings),
                });
            }
            chosen.points.push(prepared);
        }
        Ok(Ok(chosen))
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
        chosen: Option<Choices>,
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
        if chosen
            .as_ref()
            .is_some_and(|c| c.source != program.lifetime_key().0 || c.points.len() != points.len())
        {
            return Err(fault(
                "ordered material selection changed original programme",
            ));
        }
        self.begin(accepted);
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
                            && summary
                                .raw_pools
                                .iter()
                                .all(|&serial| accepted_current.pool_live_image_count(serial) == 0)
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
                    && summary
                        .raw_pools
                        .iter()
                        .all(|&serial| pending_current.pool_live_image_count(serial) == 0)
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
        let mut chosen = chosen;
        // Whole-chunk O(1) alias-clean + steady-target fast path:
        // Fires when selections are absent, already chosen from preselected, or
        // all `whole_program_safe` worker-preselected; raw writes are absent or
        // coalesced into `raw_write_spans` disjoint from all live & chunk images;
        // no raw producers, no CPU image inputs, all writers proved, write-vs-read
        // image geometries disjoint, all unique read effects ready, and all unique
        // write effects exclusive-ready. Bypasses the per-AliasPoint loop completely.
        let has_skipped_ops = program.predicates_image_writes()
            && points.iter().any(|p| program.op_is_skipped(p.index));
        let selection_eligible = match &chosen {
            Some(c) => c.from_preselected && !has_skipped_ops,
            None => {
                !program.predicates_image_writes()
                    && summary.all_selections_preselected
                    && (!program.has_ordered_launches()
                        || !summary.preselected_binding_points.is_empty())
            }
        };
        let raw_writes_eligible = !summary.has_raw_writes || summary.raw_write_spans_complete;
        if selection_eligible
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
                let fast_launches = if let Some(c) = chosen.as_mut() {
                    Some(std::mem::take(&mut c.launches))
                } else if !summary.has_any_selection {
                    Some(Vec::new())
                } else if cut.validate_summary_preselected(summary, images, loan) {
                    if summary.preselected_binding_points.is_empty() {
                        Some(Vec::new())
                    } else {
                        let mut launches =
                            Vec::with_capacity(summary.preselected_binding_points.len());
                        let mut ok = true;
                        for &pt_idx in &summary.preselected_binding_points {
                            let point = &points[pt_idx];
                            if let Some(bindings) = point.take_preselected_bindings(images) {
                                if !bindings.is_empty() {
                                    launches.push(nvn::LaunchMaterials {
                                        at: point.index,
                                        bindings,
                                    });
                                }
                            } else {
                                ok = false;
                                break;
                            }
                        }
                        ok.then_some(launches)
                    }
                } else {
                    None
                };
                if let Some(launches) = fast_launches {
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
                    self.encoding.append(
                        device,
                        program,
                        Step {
                            bridges: Vec::new(),
                            launches,
                            report_demands,
                        },
                    );
                    return Ok(());
                }
            }
        }
        let mut uploads = Vec::new();
        let mut observed = smallvec::SmallVec::<[(u64, bool); 2]>::new();
        let result: Result<Step, BootFault> = (|| {
            let (mut prepared, mut launches) = match chosen {
                Some(chosen) => (Some(chosen.points.into_iter()), chosen.launches),
                None => (None, Vec::new()),
            };
            let mut bridges = Vec::new();
            self.word_cache.clear();
            self.strided_cache.clear();
            cut.state.reset_word_invalidations();
            let mut word_cache_gen = cut.state.words_gen;
            // Earlier points can change the producer for a later consumer.
            // Preserve that path's fragment projection and fresh selection.
            // A sole point consumes the capture loan directly; a gated
            // body already owns its exact selected products.
            if prepared.is_none()
                && points.len() > 1
                && loan.can_project()
                && points.iter().any(|p| {
                    p.selection
                        && !program.op_is_skipped(p.index)
                        && !cut.has_valid_preselected(p, images)
                })
            {
                cut.project_words(
                    points.iter().filter(|p| {
                        p.selection
                            && !program.op_is_skipped(p.index)
                            && !cut.has_valid_preselected(p, images)
                    }),
                    loan,
                    &mut self.word_cache,
                );
            }
            let acc_gen = if cut.accepted.current.has_any_images() {
                cut.accepted.current.image_insert_gen()
            } else {
                0
            };
            let mut all_points_accepted_clean =
                !program_raw_clean && acc_gen != 0 && !has_skipped_ops;
            for point in points {
                if program.op_is_skipped(point.index)
                    && (prepared.is_some() || !point.selection || program.bound_launch_count() != 0)
                {
                    if let Some(chosen) = &mut prepared {
                        let _ = chosen.next();
                    }
                    loan.finish_operation();
                    continue;
                }
                if cut.state.words_gen != word_cache_gen {
                    if cut.state.invalidated_words_overflow {
                        self.word_cache.clear();
                        self.strided_cache.clear();
                    } else if !cut.state.invalidated_words_ranges.is_empty() {
                        self.word_cache
                            .invalidate_ranges(&cut.state.invalidated_words_ranges);
                        self.strided_cache
                            .invalidate_ranges(&cut.state.invalidated_words_ranges);
                    }
                    cut.state.reset_word_invalidations();
                    word_cache_gen = cut.state.words_gen;
                }
                let physical = &program.access_points()[point.source_point].physical;
                let mut selected = if let Some(chosen) = &mut prepared {
                    chosen.next().unwrap()
                } else if let Some(pre) =
                    cut.try_take_preselected(point, images, loan, &mut self.word_cache, false)
                {
                    loan.finish_operation();
                    Some(pre)
                } else {
                    let has_selection = cut.select_into(
                        point,
                        physical,
                        loan,
                        &mut self.word_cache,
                        &mut self.strided_cache,
                        &mut self.selected_scratch,
                    );
                    loan.finish_operation();
                    if has_selection {
                        Some(point.link_slice(&mut self.selected_scratch, device, images)?)
                    } else {
                        None
                    }
                };
                let producer = program.raw_producer(point.index);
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
                    operation::Images::Point(point, selected.as_ref()),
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
                        // The cut has excluded prior GPU producers before
                        // allowing the CPU snapshot at the programme prefix.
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
                if let Some(selected) = &mut selected
                    && !selected.bindings.is_empty()
                {
                    launches.push(nvn::LaunchMaterials {
                        at: point.index,
                        bindings: std::mem::take(&mut selected.bindings),
                    });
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
            }
            if all_points_accepted_clean {
                summary
                    .clean_accepted_gen
                    .store(acc_gen, std::sync::atomic::Ordering::Relaxed);
            }
            loan.finish_operation();
            Ok(Step {
                bridges,
                launches,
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
        let (pending, replicas, diag) = self.state.finish_with_diag();
        Ok(AliasBatch {
            programs,
            pending,
            replicas,
            bridges: encoding.count,
            bytes: encoding.bytes,
            direct: encoding.direct,
            diag,
        })
    }
}
