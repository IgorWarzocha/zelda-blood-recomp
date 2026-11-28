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
        return with_native_owner(
            cpu,
            &owners.gpu,
            &owners.recorders,
            "NVN recorder registry",
            |gpu, book, cpu, waited| {
                let mut call = Call {
                    cpu,
                    deferred: None,
                    can_retry,
                };
                guest_commands::initialize_native(gpu, book, &mut call, waited)?;
                Ok(call.deferred)
            },
        );
    }
    // The original event and mode fault precedes recorder lookup. Select its
    // immutable backing once and retain it through any owner wait.
    let event = if meta.recorder_event {
        with_owner_marked(cpu, &owners.gpu, "native NVN device", |gpu, cpu, _| {
            guest_commands::RecorderEvent::capture(
                gpu,
                &Call {
                    cpu,
                    deferred: None,
                    can_retry,
                },
                meta.name,
            )
        })?
    } else {
        guest_commands::RecorderEvent::empty()
    };
    let (recorder, hit) = select(cpu, owners, meta.special, can_retry)?;
    with_native_owner(
        cpu,
        &owners.gpu,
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
