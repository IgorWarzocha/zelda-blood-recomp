//! Carry a ready physical prefix while the SDK admits later alias operands.
use super::*;
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Encoding {
    workers: Option<Arc<nvn::RecordingPool>>,
    linked: Option<Result<nvn::OrderedBatch, nvn::Error>>,
    audit_programs: Vec<nvn::Program>,
    audit_steps: Vec<Step>,
    seeds: VecDeque<(usize, nvn::Program)>,
    waits: VecDeque<(usize, nvn::Submission)>,
    pub(super) logical: usize,
    pub(super) count: usize,
    pub(super) bytes: u64,
    pub(super) direct: usize,
}

impl Encoding {
    pub(super) fn new(workers: Option<Arc<nvn::RecordingPool>>) -> Self {
        Self {
            workers,
            ..Self::default()
        }
    }

    pub(super) fn wait_before_suffix(&mut self, producer: nvn::Submission) {
        self.waits.push_back((self.logical, producer));
    }

    pub(super) fn sealable_head(&self) -> usize {
        if !self.seeds.is_empty() || !self.waits.is_empty() {
            return 0;
        }
        match &self.linked {
            Some(Ok(linked)) => linked.sealable_head(),
            _ => 0,
        }
    }

    pub(super) fn seed(&mut self, program: nvn::Program, audit: bool) {
        let at = self.logical;
        self.logical += 1;
        if audit {
            self.audit_programs.push(program);
            self.audit_steps.push(Step::default());
        } else {
            // Source capture may still own SharedSpace. A physical group join
            // must not run under that loan.
            self.seeds.push_back((at, program));
        }
    }

    pub(super) fn append(
        &mut self,
        device: &mut nvn::Device,
        program: &nvn::Program,
        step: Step,
        audit: bool,
    ) {
        let at = self.logical;
        self.logical += 1;
        if audit {
            // Diagnostic preflight needs the full sequence and can stop an
            // oversized group before driver encoding. Normal issue omits it.
            self.audit_programs.push(program.clone());
            self.audit_steps.push(step);
        } else {
            self.link_seeds(device);
            self.link(device, at, program, step);
        }
    }

    fn link_seeds(&mut self, device: &mut nvn::Device) {
        while let Some((at, program)) = self.seeds.pop_front() {
            self.link(device, at, &program, Step::default());
        }
    }

    fn link(&mut self, device: &mut nvn::Device, at: usize, program: &nvn::Program, step: Step) {
        let linked = self
            .linked
            .get_or_insert_with(|| nvn::OrderedBatch::new(device, self.workers.clone()));
        let Ok(batch) = linked else { return };
        let result = (|| {
            Self::waits_before(&mut self.waits, device, batch, at)?;
            if step.bridges.is_empty() && !program.needs_linking() {
                return batch.append(device, program, &[], &[]).map(|_| ());
            }
            let transfers: Vec<_> = step
                .bridges
                .iter()
                .map(|b| {
                    let shape = &b.image.geometry;
                    self.bytes += b.bytes();
                    self.direct += usize::from(b.replica.is_some());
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
            self.count += transfers.len();
            let reused = batch.append_observed(
                device,
                program,
                &transfers,
                &step.launches,
                &step.report_demands,
            )?;
            if platform::frame_trace::event_enabled("nvn_ordered_encoding") {
                let bound = program.bound_launch_count();
                let launches = step.launches.len() + bound;
                if launches != 0 {
                    platform::frame_trace::event(
                        "nvn_ordered_encoding",
                        format_args!(
                            "launches={launches} bound={bound} bridges={} reused={reused}",
                            transfers.len()
                        ),
                    );
                }
            }
            Ok(())
        })();
        // A native error must not replace a later error in the earlier
        // source/alias phase of this same transaction. Surface at finish.
        if let Err(error) = result {
            *linked = Err(error);
        }
    }

    fn waits_before(
        waits: &mut VecDeque<(usize, nvn::Submission)>,
        device: &nvn::Device,
        batch: &mut nvn::OrderedBatch,
        at: usize,
    ) -> Result<(), nvn::Error> {
        while waits.front().is_some_and(|&(index, _)| index <= at) {
            let (index, producer) = waits.pop_front().unwrap();
            if index != at {
                return Err(nvn::Error::Invalid("ordered event passed its programme"));
            }
            batch.wait_before(device, index, producer)?;
        }
        Ok(())
    }

    pub(super) fn finish(
        &mut self,
        device: &mut nvn::Device,
        audit: Option<preflight::Audit>,
    ) -> Result<nvn::LinkedBatch, BootFault> {
        self.link_seeds(device);
        if let Some(mut audit) = audit {
            let programs = std::mem::take(&mut self.audit_programs);
            for (at, step) in std::mem::take(&mut self.audit_steps)
                .into_iter()
                .enumerate()
            {
                if !step.bridges.is_empty() || programs[at].needs_linking() {
                    audit.inspect(at, &programs, step.points, &step.bridges)?;
                }
                self.link(device, at, &programs[at], step);
                if let Some(Err(error)) = &self.linked {
                    return Err(fault(error.clone()));
                }
            }
        }
        let mut linked = self
            .linked
            .take()
            .unwrap_or_else(|| nvn::OrderedBatch::new(device, self.workers.take()))
            .map_err(fault)?;
        Self::waits_before(&mut self.waits, device, &mut linked, self.logical).map_err(fault)?;
        if !self.waits.is_empty() {
            return Err(fault(
                "ordered event changed its original programme position",
            ));
        }
        linked.finish(device).map_err(fault)
    }
}
