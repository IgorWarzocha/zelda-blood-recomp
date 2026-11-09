use super::boot;
use crate::SvcStep;
use crate::fiber::FiberInit;
use crate::id::KernelError;
use crate::phase::FiberRegs;
use crate::svc::Registers;
use crate::{Fault, PreemptMode};

#[test]
fn switch_starts_a_fiber_and_returns_to_the_thread() {
    let (mut kernel, main) = boot(PreemptMode::Off);
    let id = kernel
        .initialize_fiber(FiberInit {
            addr: 0x1000,
            func: 0x2000,
            arg: 7,
            stack: 0x3000,
            size: 0x1000,
            flags: 0,
        })
        .unwrap();
    assert_eq!(kernel.current_fiber(main).unwrap(), 0);
    let from = FiberRegs {
        sp: 0x10,
        tpidr: 1,
        tpidrro: 2,
        fpcr: 3,
        fpsr: 4,
    };
    let next = kernel.switch_fiber(main, 0x1000, from).unwrap();
    assert_eq!(next.sp, (0x3000 + 0x1000) & !15);
    assert_eq!(next.tpidr, 1);
    assert_eq!(kernel.current_fiber(main).unwrap(), 0x1000);
    let back = kernel.switch_fiber(main, 0, next).unwrap();
    assert_eq!(kernel.current_fiber(main).unwrap(), 0);
    assert_eq!(back.sp, 0x10);
    kernel.switch_fiber(main, 0x1000, back).unwrap();
    let err = kernel.finalize_fiber(0x1000).unwrap_err();
    assert_eq!(err, KernelError::Fatal(Fault::FiberRunning));
    kernel.switch_fiber(main, 0, next).unwrap();
    kernel.finalize_fiber(0x1000).unwrap();
    let _ = id;
}

#[test]
fn exit_on_a_fiber_ends_the_thread() {
    let (mut kernel, main) = boot(PreemptMode::Off);
    kernel
        .initialize_fiber(FiberInit {
            addr: 0x1000,
            func: 1,
            arg: 0,
            stack: 0x3000,
            size: 0x100,
            flags: 0,
        })
        .unwrap();
    kernel
        .switch_fiber(main, 0x1000, FiberRegs::default())
        .unwrap();
    let step = kernel
        .call_svc(main, 0x0A, &mut Registers::default())
        .unwrap();
    assert_eq!(step, SvcStep::Stopped(crate::Stop::Thread));
    assert!(kernel.thread(main).unwrap().exited);
    assert!(!kernel.fibers.fibers[0].running);
}
