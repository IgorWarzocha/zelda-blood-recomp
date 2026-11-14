//! Inline consumers may check earlier sealed verdicts, never their CPU effects.
use super::{Error, Runtime, storage_fault};
use crate::native::ReplayEpoch;

enum Phase {
    Pending,
    Checked,
    HandedOff,
}

pub(in crate::native) struct RecordedFaults {
    receipt: Option<vk::SealedBatch>,
    epoch: Option<ReplayEpoch>,
    recorded: Vec<storage_fault::Recorded>,
    submitted: Vec<storage_fault::Submitted>,
    phase: Phase,
}

impl RecordedFaults {
    pub(super) fn new(
        receipt: Option<vk::SealedBatch>,
        recorded: Vec<storage_fault::Recorded>,
        submitted: Vec<storage_fault::Submitted>,
    ) -> Self {
        Self {
            receipt,
            epoch: None,
            recorded,
            submitted,
            phase: Phase::Pending,
        }
    }

    pub(super) fn register(&mut self, epoch: ReplayEpoch) {
        self.epoch = Some(epoch);
    }

    pub(super) fn retained_bytes(&self) -> u64 {
        self.recorded
            .iter()
            .map(|fault| fault.retained_bytes())
            .chain(self.submitted.iter().map(|fault| fault.retained_bytes()))
            .fold(0, u64::saturating_add)
    }

    fn bind(&mut self) -> Result<(), Error> {
        if !self.recorded.is_empty() {
            let batch = if self
                .recorded
                .iter()
                .any(|fault| fault.needs_parent_receipt())
            {
                Some(
                    self.receipt
                        .as_ref()
                        .ok_or(Error::Argument)?
                        .submitted()
                        .map_err(Error::Renderer)?,
                )
            } else {
                None
            };
            for fault in std::mem::take(&mut self.recorded) {
                self.submitted.push(fault.bind(batch)?);
            }
        }
        Ok(())
    }

    pub(super) fn take_submitted(&mut self) -> Result<Vec<storage_fault::Submitted>, Error> {
        if matches!(self.phase, Phase::HandedOff) {
            return Err(Error::Renderer(vk::Error::Phase));
        }
        self.bind()?;
        self.phase = Phase::HandedOff;
        Ok(std::mem::take(&mut self.submitted))
    }

    fn validate(&mut self, runtime: &Runtime, completed: &vk::Completed) -> Result<(), Error> {
        match self.phase {
            Phase::Checked => return Ok(()),
            Phase::HandedOff => return Err(Error::Renderer(vk::Error::Phase)),
            Phase::Pending => {}
        }
        self.bind()?;
        if self
            .submitted
            .iter()
            .any(|fault| !completed.covers(fault.submitted()))
        {
            return Err(Error::Renderer(vk::Error::Phase));
        }
        let mut count = 0;
        for fault in &self.submitted {
            fault.validate(completed)?;
            count += fault.count();
        }
        if count != 0 {
            runtime.complete_fault_checks(self.epoch.ok_or(Error::Argument)?, count)?;
        }
        self.phase = Phase::Checked;
        self.submitted.clear();
        Ok(())
    }
}

impl Runtime {
    pub(in crate::native) fn validate_recorded_prefix_faults(
        &self,
        completed: &vk::Completed,
    ) -> Result<(), Error> {
        for faults in &self.asynchronous.recorded_faults {
            faults
                .lock()
                .map_err(|_| Error::Argument)?
                .validate(self, completed)?;
        }
        Ok(())
    }
}
