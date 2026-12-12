use crate::{
    checkpoint,
    frame::{Frame, RET_HOST, current},
    services::{Step, callback, fault, host_slot},
};
use cpu::{Cpu, GuestFn};
use std::cell::Cell;

unsafe extern "C" {
    fn cg_lookup(pc: u64) -> Option<GuestFn>;
}

#[derive(Clone, Copy)]
struct Code {
    pc: u64,
    entry: Option<GuestFn>,
}

thread_local! {
    // Only immutable code identity, never eligibility. A migrated fibre reads
    // the receiving worker's cache.
    static CODE: [Cell<Code>; 4096] = const {
        [const { Cell::new(Code { pc: 0, entry: None }) }; 4096]
    };
}

#[inline]
unsafe fn cached_lookup(frame: *mut Frame, pc: u64) -> Option<GuestFn> {
    CODE.with(|cache| {
        let slot = &cache[((pc >> 2) ^ (pc >> 14)) as usize & 4095];
        let old = slot.get();
        if old.pc == pc && old.entry.is_some() {
            (*frame).counters.lookup_hits += 1;
            return old.entry;
        }
        (*frame).counters.lookup_misses += 1;
        let entry = cg_lookup(pc);
        if entry.is_some() {
            slot.set(Code { pc, entry });
        }
        entry
    })
}

#[inline]
pub unsafe fn overridden_in(frame: *mut Frame, pc: u64) -> bool {
    // Library::enter supplies strictly sorted addresses. All ordinary module
    // PCs precede the first registration when only host slots are installed.
    pc >= (*frame).first_override && search_overrides(frame, pc)
}

#[cold]
unsafe fn search_overrides(frame: *mut Frame, pc: u64) -> bool {
    let call = (*frame).call;
    (*call).override_count != 0
        && std::slice::from_raw_parts((*call).overrides, (*call).override_count)
            .binary_search(&pc)
            .is_ok()
}

// Let each fixed gateway lower its bound/unbound mode without exchanging a
// Rust result through a second stack frame.
#[inline(always)]
pub unsafe fn resolve(c: *mut Cpu, bound: Option<(u64, GuestFn)>) -> Step<Option<GuestFn>> {
    let initial = (*c).pc;
    let frame = current();
    if (*frame).fused && initial != RET_HOST {
        let slot = host_slot(initial);
        if slot.is_some() || overridden_in(frame, initial) {
            if checkpoint::host_call(frame, c, initial, slot)? {
                return Ok(None);
            }
        } else if !checkpoint::checkpoint(frame, c)? {
            return native_entry(frame, c, initial, bound);
        }
    } else {
        checkpoint::checkpoint(frame, c)?;
    }
    // Reentry can rebind the override owner even without redirecting PC.
    let frame = current();
    let pc = (*c).pc;
    if pc == RET_HOST {
        return Err(fault(format_args!(
            "guest jumped to return-to-host sentinel"
        )));
    }
    if host_slot(pc).is_some() || overridden_in(frame, pc) {
        callback(c, 1, pc, 0)?;
        return Ok(None);
    }
    native_entry(frame, c, pc, bound)
}

#[inline]
unsafe fn native_entry(
    frame: *mut Frame,
    c: *mut Cpu,
    pc: u64,
    bound: Option<(u64, GuestFn)>,
) -> Step<Option<GuestFn>> {
    if let Some((expected, entry)) = bound
        && pc == expected
    {
        return Ok(Some(entry));
    }
    cached_lookup(frame, pc).map(Some).ok_or_else(|| {
        fault(format_args!(
            "no compiled function at {pc:#x} (lr {:#x})",
            (*c).x[30]
        ))
    })
}
