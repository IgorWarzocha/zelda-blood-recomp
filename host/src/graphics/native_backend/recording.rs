//! Lookup retains an exact recorder; unrelated SDK buffers never share its lock.
use super::{Call, Deferred, Owners, cpu_inputs, guest_commands, with_owner_marked};
use crate::fault::BootFault;
use std::sync::Mutex;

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
    // No TLS borrow crosses a callback or owner wait. A racing Finalize remains
    // authoritative through this original owner's locked tombstone.
    with_owner_marked(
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
            guest_commands::record_local(state, &owners.recorders, &recorder, &mut call, name)?;
            Ok(call.deferred)
        },
    )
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
