//! Scene GPU validation joins the same physical and guest-publication frontier.
use super::*;
use crate::native::DeviceSession;

impl Executor {
    pub(in crate::native::replay) fn record_scene_status(
        &mut self,
        runtime: &DeviceSession,
        ticket: vk::RecordedBufferReadback,
        receipt: vk::SealedBatch,
    ) -> Result<(), Error> {
        if !runtime.phase.recording() {
            return Err(Error::Unsupported(
                "scene validation requires an owned recorded replay epoch".into(),
            ));
        }
        if !receipt.recorded().same_body(ticket.recorded())
            || !receipt.recorded().covers(ticket.recorded())
        {
            return Err(Error::Argument.context("scene status lost its original sealed body"));
        }
        runtime.record_fault_checks(1)?;
        self.recorded_storage_faults.push(Readback {
            ticket,
            checks: Vec::new(),
            evidence_required: false,
            scene_receipt: Some(receipt),
        });
        Ok(())
    }
}

pub(super) fn validate(ranges: &[&[u8]]) -> Result<(), Error> {
    let [bytes] = ranges else {
        return Err(Error::Argument);
    };
    let bytes: [u8; 4] = (*bytes).try_into().map_err(|_| Error::Argument)?;
    let status = u32::from_le_bytes(bytes);
    if status != 1 {
        return Err(Error::Unsupported(format!(
            "GPU scene camera/reconstruction validation failed: status={status:#x}; scene outputs, canonical bytes, events and presentation not published"
        )));
    }
    Ok(())
}
