//! `SendSyncRequest` (SVC 0x21).
//!
//! `sm:` speaks TIPC. Type 16 registers the client. Type 17 is
//! `GetServiceHandle` and moves a session handle. The client then sends CMIF
//! on that session. A reply whose raw header is still `SFCI` is read back as
//! result `0x1a80a` (module 10, description 212).

use kernel::Registers;

use crate::fault::BootFault;
use crate::named_port::SM_SESSION;

const MSG: usize = 0x100;
const SFCI: u32 = 0x4943_4653;
const SFCO: u32 = 0x4F43_4653;
/// TIPC command ids are encoded as `16 + command`.
const TIPC_GET_SERVICE: u32 = 17;
const SPECIAL: u32 = 0x8000_0000;
/// One move handle: pid bit 0, copy count bits 1..4, move count bits 5..8.
const ONE_MOVE: u32 = 1 << 5;
const LM_SESSION: u32 = 0x2002;
const OTHER_SESSION: u32 = 0x2003;
/// `QueryPointerBufferSize` (control command 3) reads this back.
const POINTER_BUFFER: u32 = 0x800;

pub(crate) fn answer(regs: &mut Registers, tpidrro: u64) -> Result<(), BootFault> {
    if !crate::guest_words::in_kernel(tpidrro) {
        regs.x[0] = 0;
        return Ok(());
    }
    let mut buf = [0u8; MSG];
    for (index, byte) in buf.iter_mut().enumerate() {
        *byte = crate::guest_words::read(tpidrro.wrapping_add(index as u64), 1).unwrap_or(0) as u8;
    }
    if regs.x[0] == SM_SESSION {
        reply_sm(&mut buf);
    } else {
        let located = find_sfci(&buf);
        let cmd = located.map(|at| word(&buf, at.saturating_add(8)));
        reply_cmif(&mut buf);
        if regs.x[0] == u64::from(OTHER_SESSION) {
            reply_applet(&mut buf, located, cmd);
        }
    }
    if !crate::guest_words::write(tpidrro, &buf) {
        return Err(BootFault::Lift { pc: tpidrro });
    }
    regs.x[0] = 0;
    Ok(())
}

fn reply_applet(buf: &mut [u8], located: Option<usize>, cmd: Option<u32>) {
    let Some(at) = located else { return };
    match cmd {
        // The guest reads the first word as a readable event and waits on it.
        Some(0 | 0x82) => {
            if let Some(handle) = signaled_event() {
                put(buf, 0, handle);
            }
        }
        // Command 1's data word is the applet message. The guest waits until it is 0xf.
        Some(1) => put(buf, at + 16, 0xf),
        _ => {}
    }
}

fn signaled_event() -> Option<u32> {
    crate::active::with_rest(|rest| {
        if rest.kernel.is_null() {
            None
        } else {
            // SAFETY: the kernel stays live for this boot and is not borrowed elsewhere.
            unsafe { (*rest.kernel).signaled_readable().ok() }
        }
    })
}

fn reply_sm(buf: &mut [u8]) {
    let kind = word(buf, 0);
    if kind == TIPC_GET_SERVICE {
        let handle = service_handle(&buf[8..16]);
        buf.fill(0);
        put(buf, 4, SPECIAL);
        put(buf, 8, ONE_MOVE);
        put(buf, 12, handle);
        return;
    }
    buf.fill(0);
    put(buf, 4, 1);
}

fn service_handle(name: &[u8]) -> u32 {
    if name.starts_with(b"lm") {
        LM_SESSION
    } else {
        OTHER_SESSION
    }
}

fn reply_cmif(buf: &mut [u8]) {
    let Some(at) = find_sfci(buf) else {
        return;
    };
    let version = word(buf, at + 4);
    // `QueryPointerBufferSize` reads SFCO at this word, the result at +8,
    // and the buffer size at +16.
    let end = (at + 32).min(buf.len());
    buf[at + 8..end].fill(0);
    put(buf, at, SFCO);
    put(buf, at + 4, version);
    put(buf, at + 16, POINTER_BUFFER);
}

fn find_sfci(buf: &[u8]) -> Option<usize> {
    (0..64.min(buf.len().saturating_sub(3)))
        .step_by(4)
        .find(|at| word(buf, *at) == SFCI)
}

fn word(buf: &[u8], at: usize) -> u32 {
    buf.get(at..at + 4)
        .and_then(|bytes| bytes.try_into().ok())
        .map(u32::from_le_bytes)
        .unwrap_or(0)
}

fn put(buf: &mut [u8], at: usize, value: u32) {
    if let Some(slot) = buf.get_mut(at..at + 4) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
}
