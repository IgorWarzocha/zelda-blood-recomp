mod classify;
mod entry;
mod fiber;
mod ids;
mod layout;
mod mapped;
mod sched;
mod sync;

use crate::{CoreGate, Handle, Kernel, PreemptMode, Registers, SvcStep, ThreadId};

pub fn boot(mode: PreemptMode) -> (Kernel, ThreadId) {
    let mut kernel = Kernel::new();
    kernel.set_core_gate(CoreGate::OneThreadPerCore);
    kernel.set_preempt_mode(mode);
    let main = kernel.spawn_main(0x8000_0000, 4 << 20).unwrap();
    (kernel, main)
}

pub fn create(kernel: &mut Kernel, main: ThreadId, entry: u64, prio: u8, core: i32) -> ThreadId {
    let mut regs = Registers::default();
    regs.x[1] = entry;
    regs.x[3] = 0x4000_0000u64.wrapping_add(entry.wrapping_mul(16));
    regs.x[4] = u64::from(prio);
    regs.x[5] = core as u32 as u64;
    let step = kernel.call_svc(main, 0x08, &mut regs).unwrap();
    assert!(matches!(step, SvcStep::Returned(_)), "{step:?}");
    assert_eq!(regs.x[0], 0);
    kernel
        .thread_id(Handle::from_raw(regs.x[1] as u32))
        .unwrap()
}

pub fn pin(kernel: &mut Kernel, main: ThreadId, id: ThreadId, core: u32) {
    let mut regs = Registers::default();
    regs.x[0] = u64::from(kernel.thread(id).unwrap().handle.raw());
    regs.x[1] = u64::from(core);
    regs.x[2] = 1u64 << core;
    kernel.call_svc(main, 0x0F, &mut regs).unwrap();
    assert_eq!(regs.x[0], 0);
}

pub fn start(kernel: &mut Kernel, main: ThreadId, id: ThreadId) {
    let mut regs = Registers::default();
    regs.x[0] = u64::from(kernel.thread(id).unwrap().handle.raw());
    kernel.call_svc(main, 0x09, &mut regs).unwrap();
    assert_eq!(regs.x[0], 0);
}

pub fn spawn(kernel: &mut Kernel, main: ThreadId, entry: u64, prio: u8, core: i32) -> ThreadId {
    let id = create(kernel, main, entry, prio, core);
    start(kernel, main, id);
    id
}
