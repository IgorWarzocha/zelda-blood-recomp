use super::{boot, create, pin, start};
use crate::SvcStep;
use crate::phase::Phase;
use crate::svc::{Registers, SvcHandled};
use crate::{CoreGate, Kernel, PreemptMode, WAITERS_BIT};

#[test]
fn checkpoint_runs_the_svc_only_after_the_core_returns() {
    let (mut kernel, main) = boot(PreemptMode::Off);
    let waiter = create(&mut kernel, main, 0x100, 28, 0);
    start(&mut kernel, main, waiter);
    assert_eq!(kernel.thread(waiter).unwrap().phase, Phase::CoreWait);
    assert_ne!(kernel.thread(main).unwrap().prefix.preempt, 0);
    let mut regs = Registers {
        x: [7; 31],
        ..Registers::default()
    };
    assert!(matches!(
        kernel.call_svc(main, 0x10, &mut regs).unwrap(),
        SvcStep::Parked
    ));
    assert_eq!(regs.x[0], 7);
    assert_eq!(kernel.thread(waiter).unwrap().phase, Phase::Running);
    let mut sleep = Registers::default();
    sleep.x[0] = 1_000;
    assert!(matches!(
        kernel.call_svc(waiter, 0x0B, &mut sleep).unwrap(),
        SvcStep::Parked
    ));
    let mut back = Registers::default();
    let step = kernel.poll(main, &mut back).unwrap();
    assert_eq!(step, SvcStep::Returned(SvcHandled::Kernel));
    assert_eq!(back.x[0], 0);
}

#[test]
fn inheritance_keeps_a_mutex_owner_ahead_of_a_medium_waiter() {
    let inherited = checkpoint_while_lock_is_held(PreemptMode::InheritOnly);
    let raw = checkpoint_while_lock_is_held(PreemptMode::Off);
    assert!(matches!(inherited, SvcStep::Returned(_)));
    assert!(matches!(raw, SvcStep::Parked));
}

fn checkpoint_while_lock_is_held(mode: PreemptMode) -> SvcStep {
    let (mut kernel, main) = boot(mode);
    restrict(&mut kernel, main, main);
    set_priority(&mut kernel, main, main, 50);
    let high = create(&mut kernel, main, 0x200, 28, 1);
    start(&mut kernel, main, high);
    let owner = kernel.thread(main).unwrap().handle.raw();
    kernel.write_u32(0x9000, owner | WAITERS_BIT).unwrap();
    let mut lock = Registers::default();
    lock.x[0] = u64::from(owner);
    lock.x[1] = 0x9000;
    lock.x[2] = 1;
    assert!(matches!(
        kernel.call_svc(high, 0x1A, &mut lock).unwrap(),
        SvcStep::Parked
    ));
    let mid = create(&mut kernel, main, 0x300, 40, 0);
    start(&mut kernel, main, mid);
    let mut now = Registers::default();
    kernel.call_svc(main, 0x10, &mut now).unwrap()
}

#[test]
fn disabled_preemption_waits_for_synchronize() {
    let (mut kernel, main) = boot(PreemptMode::Interrupt);
    let waiter = create(&mut kernel, main, 0x100, 28, 0);
    start(&mut kernel, main, waiter);
    let tlr = kernel.thread(main).unwrap().tlr;
    kernel.write_u32(tlr + 0x100, 1).unwrap();
    let mut regs = Registers::default();
    let step = kernel.call_svc(main, 0x10, &mut regs).unwrap();
    assert!(matches!(step, SvcStep::Returned(_)));
    assert_eq!(kernel.read_u32(tlr + 0x100).unwrap(), 1 | (1 << 16));
    assert_eq!(kernel.thread(main).unwrap().phase, Phase::Running);
    let step = kernel.call_svc(main, 0x36, &mut regs).unwrap();
    assert!(matches!(step, SvcStep::Parked));
    assert_eq!(kernel.thread(waiter).unwrap().phase, Phase::Running);
    assert_eq!(kernel.read_u32(tlr + 0x100).unwrap() & 0xFFFF_0000, 0);
}

#[test]
fn async_preempt_yields_after_the_first_spin() {
    let (mut kernel, main) = boot(PreemptMode::Interrupt);
    restrict(&mut kernel, main, main);
    set_priority(&mut kernel, main, main, 50);
    let waiter = create(&mut kernel, main, 0x100, 28, 0);
    start(&mut kernel, main, waiter);
    kernel.advance_to(250_000).unwrap();
    assert_eq!(kernel.thread(waiter).unwrap().phase, Phase::Running);
    assert_eq!(kernel.thread(main).unwrap().phase, Phase::CoreWait);
}

#[test]
fn ungated_threads_run_without_a_core() {
    let mut kernel = Kernel::new();
    kernel.set_core_gate(CoreGate::Ungated);
    kernel.set_preempt_mode(PreemptMode::Off);
    let main = kernel.spawn_main(0x8000_0000, 4 << 20).unwrap();
    assert_eq!(kernel.thread(main).unwrap().phase, Phase::Running);
    assert!(kernel.thread(main).unwrap().current_core.is_none());
    for (index, core) in [0, 1, 2, -1].into_iter().enumerate() {
        let id = super::spawn(&mut kernel, main, 0x1000 + index as u64, 40, core);
        assert_eq!(kernel.thread(id).unwrap().phase, Phase::Running);
        assert!(kernel.thread(id).unwrap().current_core.is_none());
    }
}

#[test]
fn yield_hands_the_core_to_an_equal_priority_waiter() {
    let (mut kernel, main) = boot(PreemptMode::Off);
    set_priority(&mut kernel, main, main, 40);
    let waiter = create(&mut kernel, main, 0x100, 40, 0);
    start(&mut kernel, main, waiter);
    let mut regs = Registers::default();
    regs.x[0] = 99;
    let step = kernel.call_svc(main, 0x0B, &mut regs).unwrap();
    assert!(matches!(step, SvcStep::Parked));
    assert_eq!(regs.x[0], 99);
    assert_eq!(kernel.thread(waiter).unwrap().phase, Phase::Running);
}

fn restrict(kernel: &mut Kernel, main: crate::ThreadId, id: crate::ThreadId) {
    pin(kernel, main, id, 0);
}

fn set_priority(kernel: &mut Kernel, main: crate::ThreadId, id: crate::ThreadId, priority: u8) {
    let mut regs = Registers::default();
    regs.x[0] = u64::from(kernel.thread(id).unwrap().handle.raw());
    regs.x[1] = u64::from(priority);
    kernel.call_svc(main, 0x0D, &mut regs).unwrap();
    assert_eq!(regs.x[0], 0);
}
