//! Opt-in original call observations. No execution frame or guest state changes.
use crate::{fp, observation_abi as abi};
use cpu::{Cpu, GuestFn};
use std::{arch::global_asm, sync::OnceLock};

struct Observer {
    entries: Box<[u64]>,
    invoke: abi::Observe,
}

static OBSERVER: OnceLock<Observer> = OnceLock::new();

unsafe extern "C" {
    fn cg_lookup(pc: u64) -> Option<GuestFn>;
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cg_install_observer(spec: *const abi::Observation) -> u32 {
    let Some(spec) = spec.as_ref() else { return 1 };
    if spec.version != 1
        || spec.reserved != 0
        || !(1..=8).contains(&spec.count)
        || spec.entries.is_null()
    {
        return 1;
    }
    let Some(invoke) = spec.invoke else { return 1 };
    let entries = std::slice::from_raw_parts(spec.entries, spec.count);
    if entries.windows(2).any(|pair| pair[0] >= pair[1])
        || entries
            .iter()
            .any(|&pc| pc & 3 != 0 || crate::services::reserved_leaf(pc) || cg_lookup(pc).is_none())
    {
        return 1;
    }
    // Startup-only contract: copy the small entry inventory before any guest
    // worker can run. No pointers to a caller-owned selector survive install.
    if OBSERVER
        .set(Observer {
            entries: entries.into(),
            invoke,
        })
        .is_err()
    {
        return 2;
    }
    0
}

#[inline]
pub fn contains(pc: u64) -> bool {
    OBSERVER
        .get()
        .is_some_and(|observer| observer.entries.binary_search(&pc).is_ok())
}

unsafe fn invoke(cpu: *const Cpu, phase: u32, cookie: u64) -> u64 {
    let Some(observer) = OBSERVER.get() else {
        return 0;
    };
    let guest_fp = fp::Env::capture();
    fp::host();
    let result = (observer.invoke)(cpu, phase, (*cpu).pc, cookie);
    guest_fp.restore();
    result
}

unsafe extern "C" fn begin(cpu: *const Cpu) -> u64 {
    invoke(cpu, 1, 0)
}

unsafe extern "C" fn end(cpu: *const Cpu, cookie: u64) {
    if cookie != 0 {
        invoke(cpu, 2, cookie);
    }
}

global_asm!(
    include_str!("observation.s"),
    begin = sym begin,
    end = sym end,
    options(att_syntax),
);
