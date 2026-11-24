//! Lookup retains an exact recorder; unrelated SDK buffers never share its lock.
use super::{Call, Deferred, Owners, cpu_inputs, guest_commands, with_owner_marked};
use crate::fault::BootFault;
use std::sync::Mutex;

mod native;
pub(super) use native::invoke as invoke_native;

pub(super) fn invoke(
    cpu: &mut cpu::Cpu,
    owners: &Owners,
    name: &str,
    can_retry: bool,
) -> Result<Option<Deferred>, BootFault> {
    cpu_inputs::prepare_recorder(cpu, name)?;
    if name == "nvnDeviceFinalizeCommandHandle" {
        let handle = cpu.x[1];
        let retired = with_owner_marked(
            cpu,
            &owners.recorders,
            "NVN recorder registry",
            |book, _, waited| {
                book.note_registry(waited);
                book.finalize_handle(handle)
            },
        )?;
        // A sealed program can own substantial native storage. Releasing the
        // optional SDK handle is outside the registry; submitted Arcs survive.
        drop(retired);
        return Ok(None);
    }
    let (recorder, hit) = select(cpu, owners, name, can_retry)?;
    if guest_commands::RecorderResources::owns(name) {
        // Resource lookup is immutable and short. Keep both its original owners
        // and any failure, then release GuestDevice before waiting for this
        // recorder. Resource errors still follow its tombstone/open checks.
        let inputs = with_owner_marked(cpu, &owners.gpu, "native NVN device", |gpu, cpu, _| {
            Ok(guest_commands::RecorderResources::capture(
                gpu, &cpu.x, name,
            ))
        })?;
        return with_owner_marked(
            cpu,
            recorder.state(),
            "NVN command buffer",
            |state, cpu, waited| {
                state.note_local(waited, hit);
                let mut call = Call {
                    cpu,
                    deferred: None,
                    can_retry,
                };
                inputs.record(state, &mut call)?;
                Ok(call.deferred)
            },
        );
    }
    // No TLS borrow crosses a callback or owner wait. A racing Finalize remains
    // authoritative through this original owner's locked tombstone.
    let clear_color = matches!(
        name,
        "nvnCommandBufferClearColor"
            | "nvnCommandBufferClearColori"
            | "nvnCommandBufferClearColorui"
    );
    let mut operand_admitted = false;
    let mut owner_waited = false;
    loop {
        let admission = with_owner_marked(
            cpu,
            recorder.state(),
            "NVN command buffer",
            |state, cpu, waited| {
                owner_waited |= waited;
                if clear_color && !operand_admitted {
                    // Preserve recorder, slot, then operand fault order. Ready
                    // CPU words stay on this single ordinary owner acquisition.
                    let address = state.clear_color_operand(cpu)?;
                    if let Some(read) = cpu_inputs::PendingRead::capture(address, 16)? {
                        return Ok(Admission::Read(read));
                    }
                }
                state.note_local(owner_waited, hit);
                let mut call = Call {
                    cpu,
                    deferred: None,
                    can_retry,
                };
                guest_commands::record_local(state, &owners.recorders, &recorder, &mut call, name)?;
                Ok(Admission::Recorded(call.deferred))
            },
        )?;
        match admission {
            Admission::Recorded(deferred) => return Ok(deferred),
            Admission::Read(read) => {
                // No recorder or device guard crosses producer work. Retain this
                // exact Arc, then record_local rechecks its tombstone and slot.
                // Concurrent Finalize cannot redirect this call to a replacement.
                // This untouched admission does not consume the refill retry.
                read.admit(cpu)?;
                operand_admitted = true;
            }
        }
    }
}

/// Capture one original incarnation without holding the native device owner.
fn select(
    cpu: &mut cpu::Cpu,
    owners: &Owners,
    name: &str,
    can_retry: bool,
) -> Result<(std::sync::Arc<guest_commands::RecorderOwner>, bool), BootFault> {
    let address = cpu.x[0];
    let selected = guest_commands::cached_recorder(&owners.recorders, address);
    let hit = selected.is_some();
    let recorder = match selected {
        Some(recorder) => recorder,
        None => {
            let recorder = with_owner_marked(
                cpu,
                &owners.recorders,
                "NVN recorder registry",
                |book, cpu, waited| match book.recorder(address, waited) {
                    Ok(recorder) => Ok(recorder),
                    Err(error) => {
                        if matches!(
                            name,
                            "nvnCommandBufferCallCommands" | "nvnCommandBufferCopyCommands"
                        ) {
                            let call = Call {
                                cpu,
                                deferred: None,
                                can_retry,
                            };
                            guest_commands::validate_handles(book, &call)?;
                        }
                        Err(error)
                    }
                },
            )?;
            guest_commands::retain_recorder(&owners.recorders, address, &recorder);
            recorder
        }
    };
    Ok((recorder, hit))
}

enum Admission {
    Recorded(Option<Deferred>),
    Read(cpu_inputs::PendingRead),
}

impl Call<'_> {
    /// Nested SDK owners keep the original continuation and retry state.
    /// Contention releases the original vCPU grant; the outermost owner loan
    /// restores it only after every enclosing SDK guard has dropped.
    pub(in crate::graphics) fn with_owner<T, S>(
        &mut self,
        owner: &Mutex<S>,
        what: &'static str,
        dispatch: impl FnOnce(&mut S, &mut Call<'_>, bool) -> Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        let can_retry = self.can_retry;
        let deferred = &mut self.deferred;
        with_owner_marked(self.cpu, owner, what, |state, cpu, waited| {
            let mut call = Call {
                cpu,
                deferred: deferred.take(),
                can_retry,
            };
            let result = dispatch(state, &mut call, waited);
            *deferred = call.deferred;
            result
        })
    }
}
