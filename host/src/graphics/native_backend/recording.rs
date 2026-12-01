//! Lookup retains an exact recorder; unrelated SDK buffers never share its lock.
use super::{
    Call, Deferred, Owners, ProcMeta, SpecialProc, cpu_inputs, guest_commands, with_owner_marked,
};
use crate::fault::BootFault;
use std::sync::Mutex;

mod native {
    //! Native recorder callbacks borrow GuestDevice only once the recorder is free.
    //! A contended recorder wait performs no callback effects and keeps its Arc.
    use super::super::ownership::with_native_owner;
    use super::{
        Call, Deferred, Owners, ProcMeta, SpecialProc, guest_commands, select, with_owner_marked,
    };
    use crate::fault::BootFault;

    pub(in crate::graphics::native_backend) fn invoke(
        cpu: &mut cpu::Cpu,
        owners: &Owners,
        meta: &'static ProcMeta,
        can_retry: bool,
    ) -> Result<Option<Deferred>, BootFault> {
        if meta.special == SpecialProc::CommandBufferInitialize {
            let device_ref =
                super::super::devices::lookup_shared(&owners.device_abi, cpu.x[1])?;
            let sealing = owners.sealing.clone();
            return with_owner_marked(
                cpu,
                &owners.recorders,
                "NVN recorder registry",
                |book, cpu, waited| {
                    let mut call = Call {
                        cpu,
                        deferred: None,
                        can_retry,
                    };
                    guest_commands::initialize_native_shared(
                        device_ref,
                        sealing,
                        book,
                        &mut call,
                        waited,
                    )?;
                    Ok(call.deferred)
                },
            );
        }
        // Event recording uses the shared RwLock mirror and per-recorder lock
        // without acquiring owners.gpu, preserving exact event-before-recorder
        // fault ordering.
        if meta.recorder_event {
            let event = guest_commands::RecorderEvent::capture_shared(
                &owners.events,
                &Call {
                    cpu,
                    deferred: None,
                    can_retry,
                },
                meta.name,
            )?;
            let (recorder, hit) = select(cpu, owners, meta.special, can_retry)?;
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
                    guest_commands::record_event(state, &mut call, event)?;
                    Ok(call.deferred)
                },
            );
        }
        // Texture binding, clear, and copy recording read only the shared
        // TextureObjects RwLock and mutate only the per-buffer recorder, off owners.gpu.
        if meta.recorder_texture {
            super::cpu_inputs::prepare_recorder(cpu, meta.recorder_input)?;
            let (recorder, hit) = select(cpu, owners, meta.special, can_retry)?;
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
                    state.record_texture(&owners.textures, &mut call, meta.name)?;
                    Ok(call.deferred)
                },
            );
        }
        // Deferred buffer upload/fill recording captures bytes under only the
        // per-buffer recorder lock, completely off owners.gpu.
        if meta.recorder_transfer {
            super::cpu_inputs::prepare_recorder(cpu, meta.recorder_input)?;
            let (recorder, hit) = select(cpu, owners, meta.special, can_retry)?;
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
                    state.record_transfer(&mut call, meta.name)?;
                    Ok(call.deferred)
                },
            );
        }
        let event = guest_commands::RecorderEvent::empty();
        let (recorder, hit) = select(cpu, owners, meta.special, can_retry)?;
        with_native_owner(
            cpu,
            owners,
            recorder.state(),
            "NVN command buffer",
            |gpu, state, cpu, waited| {
                state.note_native(waited, hit);
                let mut call = Call {
                    cpu,
                    deferred: None,
                    can_retry,
                };
                if !guest_commands::record_native(gpu, state, &mut call, meta.name, event)? {
                    return Err(super::super::unsupported());
                }
                Ok(call.deferred)
            },
        )
    }
}
pub(super) use native::invoke as invoke_native;

pub(super) fn invoke(
    cpu: &mut cpu::Cpu,
    owners: &Owners,
    meta: &'static ProcMeta,
    can_retry: bool,
) -> Result<Option<Deferred>, BootFault> {
    cpu_inputs::prepare_recorder(cpu, meta.recorder_input)?;
    if meta.special == SpecialProc::DeviceFinalizeCommandHandle {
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
    let (recorder, hit) = select(cpu, owners, meta.special, can_retry)?;
    if meta.recorder_resources {
        // Resource lookup uses shared RwLock mirrors independently of owners.gpu.
        // Resource errors still follow the recorder's tombstone/open checks.
        let inputs = guest_commands::RecorderResources::capture_shared(
            &owners.buffers,
            &owners.programs,
            &owners.descriptor_objects,
            &cpu.x,
            meta.name,
        );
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
    let clear_color = meta.special == SpecialProc::ClearColor;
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
                guest_commands::record_local(
                    state,
                    &owners.recorders,
                    &owners.lists,
                    &recorder,
                    &mut call,
                    meta.name,
                    meta.scalar,
                )?;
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
    special: SpecialProc,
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
                        if special == SpecialProc::CallOrCopyCommands {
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
