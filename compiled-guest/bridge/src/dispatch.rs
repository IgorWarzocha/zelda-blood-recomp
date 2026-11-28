use crate::{
    checkpoint,
    frame::{Frame, Override, RET_HOST, current},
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

#[unsafe(no_mangle)]
unsafe extern "C" fn cg_cached_lookup(pc: u64) -> Option<GuestFn> {
    CODE.with(|cache| {
        let slot = &cache[((pc >> 2) ^ (pc >> 14)) as usize & 4095];
        let old = slot.get();
        if old.pc == pc && old.entry.is_some() {
            (*current()).counters.lookup_hits += 1;
            return old.entry;
        }
        (*current()).counters.lookup_misses += 1;
        let entry = cg_lookup(pc);
        if entry.is_some() {
            slot.set(Code { pc, entry });
        }
        entry
    })
}

pub unsafe fn overridden(pc: u64) -> bool {
    overridden_in(current(), pc)
}

pub unsafe fn overridden_in(frame: *mut Frame, pc: u64) -> bool {
    let entry = &mut (*frame).override_cache[((pc >> 2) ^ (pc >> 10)) as usize & 63];
    if entry.kind != 0 && entry.pc == pc {
        return entry.kind == 2;
    }
    let call = (*frame).call;
    let mut lo = 0;
    let mut hi = (*call).override_count;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if *(*call).overrides.add(mid) < pc {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let found = lo < (*call).override_count && *(*call).overrides.add(lo) == pc;
    *entry = Override {
        pc,
        kind: if found { 2 } else { 1 },
    };
    found
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cg_overridden(pc: u64) -> i32 {
    i32::from(overridden(pc))
}

// Let each fixed gateway lower its bound/unbound mode without exchanging a
// Rust result through a second stack frame.
#[inline(always)]
pub unsafe fn resolve(c: *mut Cpu, bound: Option<(u64, GuestFn)>) -> Step<Option<GuestFn>> {
    let initial = (*c).pc;
    let preflight = (*current()).fused && initial != RET_HOST;
    let still_native = if preflight {
        let slot = host_slot(initial);
        if slot.is_some() || overridden(initial) {
            if checkpoint::host_call(c, initial, slot)? {
                return Ok(None);
            }
            false
        } else {
            !checkpoint::checkpoint(c)?
        }
    } else {
        checkpoint::checkpoint(c)?;
        false
    };
    let pc = (*c).pc;
    if pc == RET_HOST {
        return Err(fault(format_args!(
            "guest jumped to return-to-host sentinel"
        )));
    }
    // Only reuse a non-host verdict across a checkpoint that never entered
    // the host. A callback can redirect PC or rebind the live override owner.
    if !(still_native && pc == initial) && (host_slot(pc).is_some() || overridden(pc)) {
        callback(c, 1, pc, 0)?;
        return Ok(None);
    }
    if let Some((expected, entry)) = bound
        && pc == expected
    {
        return Ok(Some(entry));
    }
    cg_cached_lookup(pc).map(Some).ok_or_else(|| {
        fault(format_args!(
            "no compiled function at {pc:#x} (lr {:#x})",
            (*c).x[30]
        ))
    })
}
