use super::boot;
use crate::SvcStep;
use crate::id::{FIRST_THREAD_ID, KernelResult};
use crate::query::{QueryView, STATE_FREE, STATE_STACK, clip_main_stack};
use crate::svc::{Registers, SvcHandled, SvcOwner};
use crate::{Fault, Handle, KernelError, PreemptMode};

#[test]
fn main_thread_is_the_first_handle_and_id() {
    let (kernel, main) = boot(PreemptMode::Off);
    let thread = kernel.thread(main).unwrap();
    assert_eq!(thread.id.raw(), FIRST_THREAD_ID);
    assert_eq!(thread.handle.raw(), 0x1001);
    assert!(thread.is_main);
    assert_eq!(kernel.threads_created(), 1);
}

#[test]
fn create_thread_rejects_a_priority_or_core_outside_the_range() {
    let (mut kernel, main) = boot(PreemptMode::Off);
    let mut regs = Registers::default();
    regs.x[1] = 0x100;
    regs.x[3] = 0x2000;
    regs.x[4] = 27;
    regs.x[5] = 0;
    kernel.call_svc(main, 0x08, &mut regs).unwrap();
    assert_eq!(regs.x[0], u64::from(KernelResult::BadState.code()));
}

#[test]
fn entry_svc_answers_and_stops() {
    let (mut kernel, main) = boot(PreemptMode::Off);
    let mut info = Registers::default();
    info.x[1] = 0;
    kernel.call_svc(main, 0x29, &mut info).unwrap();
    assert_eq!(info.x[0], 0);
    assert_eq!(info.x[1], 0x3f);
    info.x[1] = 99;
    let err = kernel.call_svc(main, 0x29, &mut info).unwrap_err();
    assert_eq!(err, KernelError::Fatal(Fault::Svc { imm: 0x29 }));
    let mut brk = Registers::default();
    brk.x[0] = 0x8000_0000;
    kernel.call_svc(main, 0x26, &mut brk).unwrap();
    assert_eq!(brk.x[0], 0);
    brk.x[0] = 1;
    assert!(matches!(
        kernel.call_svc(main, 0x26, &mut brk).unwrap_err(),
        KernelError::Fatal(Fault::Svc { imm: 0x26 })
    ));
    kernel.write_bytes(0xE000, b"hi").unwrap();
    let mut debug = Registers::default();
    debug.x[0] = 0xE000;
    debug.x[1] = 2;
    kernel.call_svc(main, 0x27, &mut debug).unwrap();
    assert_eq!(debug.x[0], 0);
    assert_eq!(kernel.debug_text(), &[b"hi".to_vec()]);
}

#[test]
fn memory_and_ipc_are_routed_and_named_gaps_stop() {
    let (mut kernel, main) = boot(PreemptMode::Off);
    let mut regs = Registers::default();
    regs.x[0] = 99;
    let step = kernel.call_svc(main, 0x01, &mut regs).unwrap();
    assert_eq!(
        step,
        SvcStep::Returned(SvcHandled::Routed(SvcOwner::Memory))
    );
    assert_eq!(regs.x[0], 99);
    let step = kernel.call_svc(main, 0x21, &mut regs).unwrap();
    assert_eq!(step, SvcStep::Returned(SvcHandled::Routed(SvcOwner::Ipc)));
    let err = kernel.call_svc(main, 0x13, &mut regs).unwrap_err();
    assert_eq!(err, KernelError::Fatal(Fault::Svc { imm: 0x13 }));
    assert!(matches!(
        kernel.call_svc(main, 0x1E, &mut regs).unwrap_err(),
        KernelError::Fatal(Fault::Svc { imm: 0x1E })
    ));
}

#[test]
fn map_memory_into_the_main_stack_is_rejected() {
    let (mut kernel, main) = boot(PreemptMode::Off);
    let stack = kernel.main_stack().unwrap();
    let mut regs = Registers::default();
    regs.x[0] = stack.base + 0x100;
    regs.x[2] = 0x1000;
    kernel.call_svc(main, 0x04, &mut regs).unwrap();
    assert_eq!(regs.x[0], u64::from(KernelResult::InvalidStateMem.code()));
    regs.x[0] = 0x1000;
    let step = kernel.call_svc(main, 0x04, &mut regs).unwrap();
    assert_eq!(
        step,
        SvcStep::Returned(SvcHandled::Routed(SvcOwner::Memory))
    );
    let mut info = QueryView {
        base: 0,
        size: 0x1000_0000,
        state: STATE_FREE,
        perm: 0,
    };
    clip_main_stack(stack.base - 1, &mut info, stack.base, stack.size);
    assert!(info.base < stack.base);
    info = QueryView {
        base: 0,
        size: 1,
        state: 0,
        perm: 0,
    };
    clip_main_stack(stack.base, &mut info, stack.base, stack.size);
    assert_eq!(info.state, STATE_STACK);
}

#[test]
fn exit_process_stops_instead_of_returning_unimplemented() {
    let (mut kernel, main) = boot(PreemptMode::Off);
    let step = kernel
        .call_svc(main, 0x07, &mut Registers::default())
        .unwrap();
    assert_eq!(step, SvcStep::Stopped(crate::Stop::Process(0)));
    let _ = Handle::CURRENT_THREAD;
}
