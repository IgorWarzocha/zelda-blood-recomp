//! Short registry transactions publish or revoke original recorder incarnations.
use super::{
    Buffer, CONTROL_RECORDING, Call, Counts, GuestDevice, Recorder, RecorderOwner, add, fault,
};
use crate::{fault::BootFault, graphics::guest_commands::Recorders};
use std::sync::{Arc, Mutex};

pub(super) fn initialize(
    guest: &mut GuestDevice,
    book: &Mutex<Recorders>,
    call: &mut Call<'_>,
) -> Result<bool, BootFault> {
    call.with_owner(book, "NVN recorder registry", |state, call, waited| {
        state.note_registry(waited);
        let x = call.cpu.x;
        let address = x[0];
        if state.buffers.contains_key(&address) {
            return Err(fault(("NVN command buffer already initialized", address)));
        }
        let owner = guest.device_abi.reference(x[1])?;
        let mut bytes = [0; 0xa0];
        bytes[..4].copy_from_slice(b"CMDB");
        bytes[0x20..0x28].copy_from_slice(&u64::MAX.to_le_bytes());
        bytes[0x40..0x48].copy_from_slice(&x[1].to_le_bytes());
        call.write(address, &bytes)?;
        state.buffers.insert(
            address,
            Arc::new(RecorderOwner::new(owner, guest.device.sealing())),
        );
        call.cpu.x[0] = 1;
        Ok(true)
    })
}

pub(super) fn local(
    recorder: &mut Recorder,
    book: &Mutex<Recorders>,
    expected: &Arc<RecorderOwner>,
    call: &mut Call<'_>,
    name: &str,
) -> Result<bool, BootFault> {
    let x = call.cpu.x;
    let address = x[0];
    match name {
        "nvnCommandBufferFinalize" => {
            if recorder.buffer(address)?.open.is_some() {
                return Err(fault(("finalizing an open NVN command buffer", address)));
            }
            call.write(address, &[0; 4])?;
            let retired = call.with_owner(book, "NVN recorder registry", |state, _, waited| {
                state.note_registry(waited);
                let current = state
                    .buffers
                    .get(&address)
                    .filter(|current| Arc::ptr_eq(current, expected))
                    .ok_or_else(|| fault(("retired NVN command buffer incarnation", address)))?;
                // Revoke selection before replacing the address. A selection
                // already admitted still locks this exact owner and observes
                // its tombstone; it never retries against a newer incarnation.
                current.retire();
                let buffer = recorder.buffer.take();
                state
                    .recording
                    .include(std::mem::take(&mut recorder.counts));
                let entry = state.buffers.remove(&address);
                Ok((buffer, entry))
            })?;
            drop(retired);
        }
        "nvnCommandBufferAddControlMemory" => {
            let buffer = recorder.buffer(address)?;
            let end = add(x[1], x[2])?;
            let (retired, receipt) =
                call.with_owner(book, "NVN recorder registry", |state, _, waited| {
                    state.note_registry(waited);
                    let keys: Vec<_> = state
                        .control_owners
                        .range(x[1]..end)
                        .map(|(&key, _)| key)
                        .collect();
                    let mut retired = Vec::new();
                    for key in keys {
                        for handle in state.control_owners.remove(&key).unwrap() {
                            if let Some(list) = state.lists.remove(&handle) {
                                state.retired_handles += 1;
                                let prior = state.procedures.retire(handle, &list);
                                retired.push((list, prior));
                            }
                        }
                    }
                    let receipt = state.procedures.admit(x[1], end, state.next_handle);
                    Ok((retired, receipt))
                })?;
            buffer.control_procedures = Some(receipt);
            buffer.control_base = x[1];
            buffer.control_size = x[2];
            buffer.control_used = 0;
            // Revocation is atomic in the book; freeing native list storage
            // does not prevent unrelated command buffers from recording.
            drop(retired);
        }
        _ => return Ok(false),
    }
    Ok(true)
}

pub(super) fn finish(
    buffer: &mut Buffer,
    counts: &mut Counts,
    book: &Mutex<Recorders>,
    call: &mut Call<'_>,
    address: u64,
) -> Result<u64, BootFault> {
    // The buffer owner covers both the walk and publication. No command or
    // binding can change between this immutable summary and its sealed list.
    let summary = buffer.list()?.summary();
    // This is an optional nomination only. The checked original control/handle
    // publication and its faults remain inside the registry transaction below.
    let pos = if buffer.control_used < buffer.control_size {
        buffer.control_used
    } else {
        0
    };
    let control = (buffer.control_base != 0)
        .then(|| buffer.control_base.checked_add(pos))
        .flatten();
    let procedures = control.and_then(|_| {
        super::super::list::procedures::Product::capture(
            &buffer.device,
            buffer.open.as_ref().unwrap(),
        )
    });
    let (id, applied) = call.with_owner(book, "NVN recorder registry", |state, call, waited| {
        state.note_registry(waited);
        let id = add(state.next_handle, 1)?;
        let used = add(buffer.control_used, CONTROL_RECORDING)?;
        let pos = if buffer.control_used < buffer.control_size {
            buffer.control_used
        } else {
            0
        };
        let owner = (buffer.control_base != 0)
            .then(|| add(buffer.control_base, pos))
            .transpose()?;
        call.write(add(address, 4)?, &0u32.to_le_bytes())?;
        state.procedures.record(
            buffer.next_draw_site + buffer.next_compute_site,
            owner.is_some(),
        );
        let applied = procedures.map(|product| {
            state.procedures.adopt(
                owner.unwrap(),
                buffer.control_procedures.as_ref(),
                product,
                buffer.open.as_mut().unwrap(),
            )
        });
        state.next_handle = id;
        if let Some(owner) = owner {
            state.control_owners.entry(owner).or_default().insert(id);
        }
        buffer.control_used = used;
        state.lists.insert(
            id,
            Arc::new(buffer.open.take().unwrap().finish(
                buffer.device.clone(),
                owner,
                summary,
                applied.as_ref().map(|a| a.product.clone()),
            )),
        );
        state.recording.include(std::mem::take(counts));
        state.sealed_handles += 1;
        Ok((id, applied))
    })?;
    if let Some(applied) = &applied {
        applied
            .product
            .remember(&mut buffer.draw_sites, &mut buffer.compute_sites);
    }
    drop(applied);
    Ok(id)
}
