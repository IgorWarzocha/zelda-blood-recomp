use super::{boot, create, pin, start};
use crate::SvcStep;
use crate::id::KernelResult;
use crate::phase::Phase;
use crate::svc::Registers;
use crate::{PreemptMode, WAITERS_BIT};

#[test]
fn lock_handoff_wakes_lowest_priority_then_earliest() {
    let (mut kernel, main) = boot(PreemptMode::Off);
    let early = create(&mut kernel, main, 0x11, 30, 1);
    let late = create(&mut kernel, main, 0x12, 30, 2);
    let worse = create(&mut kernel, main, 0x13, 40, 0);
    pin(&mut kernel, main, worse, 3);
    start(&mut kernel, main, early);
    start(&mut kernel, main, late);
    start(&mut kernel, main, worse);
    let owner = 0x111u32;
    kernel.write_u32(0xA000, owner | WAITERS_BIT).unwrap();
    for (id, tag) in [(early, 0xA1u32), (late, 0xA2), (worse, 0xA3)] {
        let mut regs = Registers::default();
        regs.x[0] = u64::from(owner);
        regs.x[1] = 0xA000;
        regs.x[2] = u64::from(tag);
        assert!(matches!(
            kernel.call_svc(id, 0x1A, &mut regs).unwrap(),
            SvcStep::Parked
        ));
    }
    for expected in [0xA1u32 | WAITERS_BIT, 0xA2 | WAITERS_BIT, 0xA3, 0] {
        let mut regs = Registers::default();
        regs.x[0] = 0xA000;
        kernel.call_svc(main, 0x1B, &mut regs).unwrap();
        assert_eq!(kernel.read_u32(0xA000).unwrap(), expected);
    }
}

#[test]
fn condvar_publishes_the_key_before_the_lock_release() {
    let (mut kernel, main) = boot(PreemptMode::Off);
    let waiter = create(&mut kernel, main, 0x21, 30, 1);
    start(&mut kernel, main, waiter);
    kernel.write_u32(0xB100, 0).unwrap();
    let mut regs = Registers::default();
    regs.x[0] = 0xB000;
    regs.x[1] = 0xB100;
    regs.x[2] = 7;
    regs.x[3] = -1i64 as u64;
    assert!(matches!(
        kernel.call_svc(waiter, 0x1C, &mut regs).unwrap(),
        SvcStep::Parked
    ));
    assert_eq!(kernel.probes.hooked_key, Some(1));
    assert_eq!(kernel.read_u32(0xB000).unwrap(), 0);
    kernel.probes.condvar_old_order = true;
    kernel.probes.hooked_key = None;
    let other = create(&mut kernel, main, 0x22, 30, 2);
    start(&mut kernel, main, other);
    kernel.write_u32(0xB300, 0).unwrap();
    let mut old = Registers::default();
    old.x[0] = 0xB200;
    old.x[1] = 0xB300;
    old.x[3] = -1i64 as u64;
    kernel.call_svc(other, 0x1C, &mut old).unwrap();
    assert_eq!(kernel.probes.hooked_key, Some(0));
}

#[test]
fn signal_to_address_modifies_by_the_waiter_count() {
    let (mut kernel, main) = boot(PreemptMode::Off);
    let waiter = create(&mut kernel, main, 0x31, 30, 1);
    start(&mut kernel, main, waiter);
    kernel.write_u32(0xC000, 5).unwrap();
    let mut wait = Registers::default();
    wait.x[0] = 0xC000;
    wait.x[1] = 0;
    wait.x[2] = 6;
    wait.x[3] = -1i64 as u64;
    assert!(matches!(
        kernel.call_svc(waiter, 0x34, &mut wait).unwrap(),
        SvcStep::Parked
    ));
    let mut signal = Registers::default();
    signal.x[0] = 0xC000;
    signal.x[1] = 2;
    signal.x[2] = 5;
    signal.x[3] = 1;
    kernel.call_svc(main, 0x35, &mut signal).unwrap();
    assert_eq!(signal.x[0], 0);
    assert_eq!(kernel.read_u32(0xC000).unwrap(), 4);
    assert_eq!(kernel.thread(waiter).unwrap().phase, Phase::Running);
}

#[test]
fn wait_synchronization_returns_the_signaled_index_and_cancel() {
    let (mut kernel, main) = boot(PreemptMode::Off);
    let mut created = Registers::default();
    kernel.call_svc(main, 0x45, &mut created).unwrap();
    let mut signal = Registers::default();
    signal.x[0] = created.x[1];
    kernel.call_svc(main, 0x11, &mut signal).unwrap();
    kernel.write_u32(0xD000, created.x[2] as u32).unwrap();
    let mut wait = Registers::default();
    wait.x[1] = 0xD000;
    wait.x[2] = 1;
    wait.x[3] = 0;
    kernel.call_svc(main, 0x18, &mut wait).unwrap();
    assert_eq!(wait.x[0], 0);
    assert_eq!(wait.x[1], 0);
    let waiter = create(&mut kernel, main, 0x41, 30, 1);
    start(&mut kernel, main, waiter);
    kernel.write_u32(0xD004, created.x[2] as u32).unwrap();
    let mut blocked = Registers::default();
    blocked.x[1] = 0xD004;
    blocked.x[2] = 1;
    blocked.x[3] = -1i64 as u64;
    let mut clear = Registers::default();
    clear.x[0] = created.x[1];
    kernel.call_svc(main, 0x12, &mut clear).unwrap();
    assert!(matches!(
        kernel.call_svc(waiter, 0x18, &mut blocked).unwrap(),
        SvcStep::Parked
    ));
    let mut cancel = Registers::default();
    cancel.x[0] = u64::from(kernel.thread(waiter).unwrap().handle.raw());
    kernel.call_svc(main, 0x19, &mut cancel).unwrap();
    let mut woke = Registers::default();
    kernel.poll(waiter, &mut woke).unwrap();
    assert_eq!(woke.x[0], u64::from(KernelResult::Cancelled.code()));
}
