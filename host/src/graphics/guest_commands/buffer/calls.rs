//! List assembly and logical sealing stay on the original recorder and handle book.
use super::{Call, Part, Recorder, add, fault, handles, lifecycle};
use crate::{fault::BootFault, graphics::guest_commands::Recorders};
use std::sync::Mutex;

pub(super) fn local(
    recorder: &mut Recorder,
    book: &Mutex<Recorders>,
    call: &mut Call<'_>,
    name: &str,
) -> Result<bool, BootFault> {
    let called = match name {
        "nvnCommandBufferCallCommands" | "nvnCommandBufferCopyCommands" => {
            // Preserve child-handle errors before an invalid or tombstoned
            // target, and retain exact immutable lists across registry release.
            Some(
                call.with_owner(book, "NVN recorder registry", |state, call, waited| {
                    state.note_registry(waited);
                    handles(state, call)
                })?,
            )
        }
        "nvnCommandBufferEndRecording" => None,
        _ => return Ok(false),
    };
    let address = call.cpu.x[0];
    let Recorder { buffer, counts } = recorder;
    let buffer = buffer
        .as_mut()
        .ok_or_else(|| fault(("retired NVN command buffer", address)))?;
    buffer.list()?;
    if let Some(called) = called {
        if !called.is_empty() {
            let copy = name == "nvnCommandBufferCopyCommands";
            let mut bytes = 0;
            for list in &called {
                if !buffer.device.same_device(&list.device) {
                    return Err(fault("NVN called command list belongs to another device"));
                }
                if copy {
                    bytes = add(bytes, list.command_bytes)?;
                }
            }
            if copy {
                if !buffer.can_charge(bytes) {
                    buffer.refill_command(call, bytes)?;
                    return Ok(true);
                }
                buffer.charge(bytes)?;
            }
            buffer.seal_chunk()?;
            buffer.settle_scalars();
            for list in called {
                let draft = buffer.list()?;
                let prefix = draft.context.clone();
                draft.sources.extend(list.sources.iter().copied());
                draft.context = draft.context.apply(&list.patch);
                draft.has_draw |= list.has_draw();
                draft.parts.push(Part::Call { list, prefix });
            }
        }
    } else {
        if buffer.control_size == 0 && buffer.control_callback && buffer.callback != 0 {
            call.defer_retry(buffer.callback, buffer.callback_args(address, true))?;
            return Ok(true);
        }
        buffer.seal_chunk()?;
        buffer.settle_scalars();
        let id = lifecycle::finish(buffer, counts, book, call, address)?;
        crate::native_threads::guest_call(
            call.cpu,
            call.cpu.pc,
            "nvn_recorder_seal",
            format_args!("buffer={address} list={id}"),
        );
        call.cpu.x[0] = id;
    }
    Ok(true)
}
