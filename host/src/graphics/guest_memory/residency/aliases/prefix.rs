//! One ordered alias/word cut, extended once per original programme.
use super::*;
use selection::{Prepared, Stats};

pub(in crate::graphics::guest_memory) struct AliasPrefix {
    state: CutState,
    initialized: bool,
    steps: Vec<Step>,
    audit: Option<preflight::Audit>,
}

struct Step {
    source: u64,
    points: usize,
    bridges: Vec<Bridge>,
    launches: Vec<nvn::LaunchMaterials>,
    selection: Stats,
}

pub(in crate::graphics::guest_memory) struct Choices {
    source: u64,
    points: Vec<Option<Prepared>>,
    launches: Vec<nvn::LaunchMaterials>,
    selection: Stats,
}

impl Choices {
    pub(in crate::graphics::guest_memory) fn launches(&self) -> &[nvn::LaunchMaterials] {
        &self.launches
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

    pub(in crate::graphics::guest_memory) fn prefix(&mut self) -> AliasPrefix {
        AliasPrefix {
            state: CutState::default(),
            initialized: false,
            steps: Vec::new(),
            audit: preflight::Audit::begin(),
        }
    }
}

impl AliasPrefix {
    pub(in crate::graphics::guest_memory) fn changes_event(&self, address: u64) -> bool {
        self.state.pending.words.changes_event(address)
    }

    fn begin(&mut self, accepted: &mut Aliases) {
        if !self.initialized {
            self.state.pending.replicas = std::mem::take(&mut accepted.replicas);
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
        let mut cut = Cut::new(accepted, std::mem::take(&mut self.state));
        cut.apply_cpu_seeds(seeds);
        self.state = cut.detach();
    }

    /// The physical copy is an ordinary programme at this exact prefix position.
    /// Its logical byte proof is the original SeedRange, not a new unknown write.
    pub(in crate::graphics::guest_memory) fn push_seed(
        &mut self,
        accepted: &mut Aliases,
        program: &nvn::Program,
        seeds: &[SeedRange],
    ) {
        self.seed(accepted, seeds);
        self.steps.push(Step {
            source: program.lifetime_key().0,
            points: 0,
            bridges: Vec::new(),
            launches: Vec::new(),
            selection: Stats::default(),
        });
    }

    pub(in crate::graphics::guest_memory) fn preserves_gated_writes(
        &self,
        accepted: &Aliases,
        points: &[AliasPoint],
    ) -> bool {
        let replicas = if self.initialized {
            &self.state.pending.replicas
        } else {
            &accepted.replicas
        };
        points.iter().all(|point| {
            point.writers.is_some()
                && point.operands(None).filter(|a| a.write).all(|a| {
                    replicas.owns(&a.image)
                        || a.image.geometry.ranges.iter().all(|range| {
                            accepted
                                .current
                                .gaps(range.clone())
                                .into_iter()
                                .all(|gap| self.state.pending.current.gaps(gap).is_empty())
                        })
                })
        })
    }

    /// Optional selection is read-only with respect to the ordered body effects.
    /// A writer anywhere in this original body denies a pre-body selector proof.
    /// A missing selection may only borrow an existing complete product.
    pub(in crate::graphics::guest_memory) fn select_ready(
        &mut self,
        accepted: &Aliases,
        program: &nvn::Program,
        points: &[AliasPoint],
        images: &mut LinkImages<'_>,
        loan: &mut WordLoan<'_>,
    ) -> Result<Result<Choices, &'static str>, BootFault> {
        let mut chosen = Choices {
            source: program.lifetime_key().0,
            points: Vec::with_capacity(points.len()),
            launches: Vec::new(),
            selection: Stats::default(),
        };
        let raw: Vec<_> = program
            .access_points()
            .iter()
            .flat_map(|point| point.physical.guest_physical())
            .collect();
        let cut = Cut::new(accepted, std::mem::take(&mut self.state));
        // The gate has not executed the body and denies every selector
        // overlap with its possible writers. Consume the actual choices
        // directly under the original loan, no predictive selector replay.
        let slots: Vec<_> = points
            .iter()
            .map(|point| {
                cut.select_blocked(
                    point,
                    &raw,
                    loan,
                    &mut chosen.selection,
                    self.audit.is_some(),
                    |at| points.iter().any(|other| other.writable_word(&[], at)),
                )
            })
            .collect();
        loan.finish_operation();
        self.state = cut.detach();
        for (point, slots) in points.iter().zip(slots) {
            let mut prepared = if let Some(slots) = slots {
                match point.link_ready(slots, images, &mut chosen.selection)? {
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
        let mut cut = Cut::new(accepted, std::mem::take(&mut self.state));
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
            let mut raw = Vec::new();
            // Earlier points can change the producer for a later consumer.
            // Preserve that path's fragment projection and fresh selection.
            // A sole point consumes the capture loan directly; a gated
            // body already owns its exact selected products.
            if prepared.is_none() && points.len() > 1 {
                cut.project_words(points.iter(), loan, self.audit.is_some());
            }
            for point in points {
                raw.clear();
                raw.extend(
                    program.access_points()[point.source_point]
                        .physical
                        .guest_physical(),
                );
                let writes = || raw.iter().copied().filter(|r| r.write);
                let mut selected = if let Some(chosen) = &mut prepared {
                    chosen.next().unwrap()
                } else {
                    let slots = cut.select(point, &raw, loan, &mut selection, self.audit.is_some());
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
                let groups = selected.as_ref().map(|p| point.selected_groups(p));
                if let Some(trace) = device.postprocess_lineage() {
                    for access in point.groups(groups.as_deref()).flat_map(rows::Group::all) {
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
                let operands = point.groups(groups.as_deref());
                let copies = if let Some(audit) = &mut self.audit {
                    cut.operation::<true>(
                        raw.iter().copied(),
                        writes(),
                        operands,
                        program.predicates_image_writes(),
                        point.writers.as_ref(),
                        &mut audit.source_visits,
                    )?
                } else {
                    cut.operation::<false>(
                        raw.iter().copied(),
                        writes(),
                        operands,
                        program.predicates_image_writes(),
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
                    for r in writes() {
                        cut.state.pending.words.record(
                            &cut.accepted.words,
                            &producer,
                            r.address..r.address + r.size,
                            event_value,
                        );
                    }
                }
                copies.append(point.index, &mut bridges)?;
            }
            loan.finish_operation();
            if self.audit.is_some() {
                selection.report(self.steps.len());
            }
            selection.emit_materials();
            Ok(Step {
                source: program.lifetime_key().0,
                points: points.len(),
                bridges,
                launches,
                selection,
            })
        })();
        self.state = cut.detach();
        self.steps.push(result?);
        Ok(())
    }

    pub(in crate::graphics::guest_memory) fn finish<'a>(
        mut self,
        accepted: &Aliases,
        device: &mut nvn::Device,
        programs: &'a [nvn::Program],
        workers: Option<&'a nvn::RecordingPool>,
        waits: &[(usize, nvn::Submission)],
    ) -> Result<AliasBatch<'a>, BootFault> {
        if programs.len() != self.steps.len()
            || programs
                .iter()
                .zip(&self.steps)
                .any(|(p, s)| p.lifetime_key().0 != s.source)
        {
            return Err(fault("ordered alias prefix changed programme sequence"));
        }
        let mut linked = nvn::OrderedBatch::new(device, programs, workers).map_err(fault)?;
        let mut count = 0;
        let mut bytes = 0;
        let mut direct = 0;
        let mut waits = waits.iter().peekable();
        for (index, step) in self.steps.iter().enumerate() {
            while let Some((_, producer)) = waits.next_if(|(at, _)| *at == index) {
                linked
                    .wait_before(device, index, producer.clone())
                    .map_err(fault)?;
            }
            if step.bridges.is_empty() && !programs[index].needs_linking() {
                continue;
            }
            if let Some(audit) = &mut self.audit {
                audit.inspect(index, programs, step.points, &step.bridges)?;
            }
            let transfers: Vec<_> = step
                .bridges
                .iter()
                .map(|b| {
                    let shape = &b.image.geometry;
                    bytes += b.bytes();
                    direct += usize::from(b.replica.is_some());
                    nvn::AliasTransfer {
                        before: b.index,
                        image: &b.image.surface,
                        raw: &shape.backing,
                        region: shape.region.as_ref().unwrap(),
                        mask: &b.mask,
                        to_raw: b.to_raw,
                        replica: b.replica.as_deref(),
                    }
                })
                .collect();
            count += transfers.len();
            let reused = linked
                .link(device, index, &transfers, &step.launches)
                .map_err(fault)?;
            step.selection
                .emit_encoding(step.launches.len(), transfers.len(), reused);
        }
        for (index, producer) in waits {
            if *index != programs.len() {
                return Err(fault(
                    "ordered event changed its original programme position",
                ));
            }
            linked
                .wait_before(device, *index, producer.clone())
                .map_err(fault)?;
        }
        self.state.report(programs.len());
        Ok(AliasBatch {
            programs: linked.finish(device).map_err(fault)?,
            pending: Cut::new(accepted, self.state).finish(),
            bridges: count,
            bytes,
            direct,
        })
    }
}
