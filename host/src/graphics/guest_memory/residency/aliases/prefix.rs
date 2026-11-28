//! One ordered alias/word cut, extended once per original programme.
use super::*;
use selection::{Prepared, Stats};
mod encoding;

pub(in crate::graphics::guest_memory) struct AliasPrefix {
    state: CutState,
    initialized: bool,
    encoding: encoding::Encoding,
    audit: Option<preflight::Audit>,
    raw_writes: Vec<Range<u64>>,
}

#[derive(Default)]
struct Step {
    points: usize,
    bridges: Vec<Bridge>,
    launches: Vec<nvn::LaunchMaterials>,
    report_demands: Vec<nvn::PhysicalSlice>,
}

pub(in crate::graphics::guest_memory) struct Choices {
    source: u64,
    points: Vec<Option<Prepared>>,
    launches: Vec<nvn::LaunchMaterials>,
    selection: Stats,
}

impl Choices {
    pub(in crate::graphics::guest_memory) fn take_launches(&mut self) -> Vec<nvn::LaunchMaterials> {
        std::mem::take(&mut self.launches)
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
            state: CutState {
                measure: platform::frame_trace::event_enabled("nvn_alias"),
                ..CutState::default()
            },
            initialized: false,
            encoding: encoding::Encoding::new(workers),
            audit: preflight::Audit::begin(),
            raw_writes: Vec::new(),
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
        self.encoding.seed(program, self.audit.is_some());
    }

    pub(in crate::graphics::guest_memory) fn preserves_gated_writes(
        &self,
        accepted: &Aliases,
        points: &[AliasPoint],
    ) -> bool {
        let replicas = if self.initialized {
            &self.state.replicas
        } else {
            &accepted.replicas
        };
        points.iter().all(|point| {
            let Some(writers) = &point.writers else {
                return false;
            };
            writers.images.iter().all(|image| {
                let coverage = &image.geometry.committed_coverage;
                let epoch = accepted.coverage_epoch.0;
                if coverage.load(Ordering::Relaxed) == epoch {
                    return true;
                }
                if replicas.owns(image) {
                    if !self.initialized {
                        coverage.store(epoch, Ordering::Relaxed);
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
                }
                true
            })
        })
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
        let mut chosen = Choices {
            source: program.lifetime_key().0,
            points: Vec::with_capacity(points.len()),
            launches: Vec::new(),
            selection: Stats::default(),
        };
        let audit = self.audit.is_some();
        let cut = Cut::new(accepted, &mut self.state);
        // The gate has not executed the body and denies every selector
        // overlap with its possible writers. Consume the actual choices
        // directly under the original loan, no predictive selector replay.
        let mut select = |point: &AliasPoint| {
            cut.select_blocked(point, loan, &mut chosen.selection, audit, |at| {
                at.checked_add(4)
                    .is_none_or(|end| program.writes_raw(at, end))
                    || points.image_writers().blocks(at)
            })
        };
        let (single, multiple) = match &**points {
            [point] => (Some(select(point)), Vec::new()),
            _ => (None, points.iter().map(select).collect::<Vec<_>>()),
        };
        loan.finish_operation();
        for (point, slots) in points.iter().zip(single.into_iter().chain(multiple)) {
            let mut prepared = if let Some(slots) = slots {
                match point.link_ready(slots, device, images, &mut chosen.selection)? {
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

    pub(in crate::graphics::guest_memory) fn append(
        &mut self,
        accepted: &mut Aliases,
        device: &mut nvn::Device,
        program: &nvn::Program,
        points: &[AliasPoint],
        images: &mut LinkImages<'_>,
        loan: &mut WordLoan<'_>,
        chosen: Option<Choices>,
        report_demands: Vec<nvn::PhysicalSlice>,
        mut image_trace: Option<&mut crate::graphics::guest_memory::lineage::MaterialImages>,
    ) -> Result<(), BootFault> {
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
        let result: Result<Step, BootFault> = (|| {
            let (mut prepared, mut launches, mut selection) = match chosen {
                Some(chosen) => (
                    Some(chosen.points.into_iter()),
                    chosen.launches,
                    chosen.selection,
                ),
                None => (None, Vec::new(), Stats::default()),
            };
            let mut bridges = Vec::new();
            // Earlier points can change the producer for a later consumer.
            // Preserve that path's fragment projection and fresh selection.
            // A sole point consumes the capture loan directly; a gated
            // body already owns its exact selected products.
            if prepared.is_none() && points.len() > 1 {
                cut.project_words(points.iter(), loan, self.audit.is_some());
            }
            for point in points {
                let physical = &program.access_points()[point.source_point].physical;
                let mut selected = if let Some(chosen) = &mut prepared {
                    chosen.next().unwrap()
                } else {
                    let slots =
                        cut.select(point, physical, loan, &mut selection, self.audit.is_some());
                    loan.finish_operation();
                    slots
                        .map(|s| point.link(s, device, images, &mut selection))
                        .transpose()?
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
                if let Some(trace) = device.postprocess_lineage() {
                    for access in point.groups(selected.as_ref()).flat_map(rows::Group::all) {
                        trace.image_alias(
                            program.input_read_provenance().0,
                            point.index,
                            &access.image.surface,
                            &access.image.geometry.ranges,
                            access.read,
                            access.write,
                        );
                    }
                }
                if let Some(trace) = image_trace.as_deref_mut() {
                    let mut observe = |group: rows::Group<'_>, qualified: bool| {
                        for access in group.all() {
                            trace.observe(
                                point.index,
                                access.image.surface.identity(),
                                access
                                    .image
                                    .geometry
                                    .region
                                    .as_ref()
                                    .ok()
                                    .map(nvn::tiling::Region::texture_region),
                                qualified,
                                access.read,
                                access.write,
                            );
                        }
                    };
                    for group in point.material_groups(selected.as_ref()) {
                        observe(group, group.selected);
                    }
                }
                let operands = point.groups(selected.as_ref());
                let copies = if let Some(audit) = &mut self.audit {
                    cut.operation::<true>(
                        operation::Raw::Program(physical),
                        &mut self.raw_writes,
                        operands,
                        program.op_is_predicated(point.index),
                        point.writers.as_ref(),
                        &mut audit.source_visits,
                    )?
                } else {
                    cut.operation::<false>(
                        operation::Raw::Program(physical),
                        &mut self.raw_writes,
                        operands,
                        program.op_is_predicated(point.index),
                        point.writers.as_ref(),
                        &mut [0; 4],
                    )?
                };
                if let Some(selected) = &mut selected
                    && !selected.bindings.is_empty()
                {
                    launches.push(nvn::LaunchMaterials {
                        at: point.index,
                        bindings: std::mem::take(&mut selected.bindings),
                    });
                }
                if let Some(producer) = producer {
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
            loan.finish_operation();
            if self.audit.is_some() {
                selection.report(self.encoding.logical);
            }
            selection.emit_materials();
            Ok(Step {
                points: points.len(),
                bridges,
                launches,
                report_demands,
            })
        })();
        self.encoding
            .append(device, program, result?, self.audit.is_some());
        Ok(())
    }

    pub(in crate::graphics::guest_memory) fn seal(
        mut self,
        device: &mut nvn::Device,
    ) -> Result<AliasBatch<nvn::BatchRecording>, BootFault> {
        self.state.report(self.encoding.logical);
        let programs = self.encoding.seal(device, self.audit)?;
        let (pending, replicas) = self.state.finish();
        Ok(AliasBatch {
            programs,
            pending,
            replicas,
            bridges: self.encoding.count,
            bytes: self.encoding.bytes,
            direct: self.encoding.direct,
        })
    }
}
