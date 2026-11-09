//! Guest entry with native stand-ins for Start, DT_INIT, and nnMain.
//!
//! The stand-ins are not the game. They prove the host calls Start with the
//! main-thread handle and the rtld callbacks, that the second callback calls
//! DT_INIT, and that Start's call to nnMain is dispatched.

use std::sync::{Arc, Mutex};

use guest_fn::{HostCall, rt_call};
use memory::{AddressSpace, GuestAddr, MODULE_WINDOW_BASE, ModuleImage, PAGE_SIZE, Range};

use crate::active;
use crate::dispatch;
use crate::enter;
use crate::fault::BootFault;
use crate::map::SharedSpace;
use crate::plan::{ModuleInit, Plan};
use crate::schedule;

static RESERVE: Mutex<()> = Mutex::new(());

pub(crate) fn lock() -> std::sync::MutexGuard<'static, ()> {
    RESERVE.lock().unwrap_or_else(|err| err.into_inner())
}

fn image_at(base: u64) -> (ModuleImage, Vec<u8>, u64) {
    let mut bytes = vec![0u8; (2 * PAGE_SIZE) as usize];
    let flag = PAGE_SIZE;
    bytes[flag as usize] = 0;
    let image = ModuleImage {
        name: "main",
        base: GuestAddr::new(base),
        size: 2 * PAGE_SIZE,
        text_end: 0x40,
        data_off: PAGE_SIZE,
    };
    (image, bytes, base + flag)
}

extern "C" fn dt_init(_cpu: *mut cpu::Cpu) {
    let flag = active::with_rest(|rest| rest.modules[0].ctor_flag);
    active::with_space(|space| space.write(GuestAddr::new(flag), &2u32.to_le_bytes()))
        .expect("constructor flag is writable");
}

extern "C" fn nn_main(_cpu: *mut cpu::Cpu) {}

extern "C" fn start_body(cpu: *mut cpu::Cpu) {
    let (ready, inits, nn) = unsafe {
        let cpu = &mut *cpu;
        let nn = active::with_rest(|rest| rest.nnmain);
        (cpu.x[2], cpu.x[3], nn)
    };
    unsafe {
        let cpu = &mut *cpu;
        rt_call(
            cpu,
            HostCall::new(ready, &[]).expect("ready"),
            dispatch::dispatch,
        );
        rt_call(
            cpu,
            HostCall::new(inits, &[]).expect("inits"),
            dispatch::dispatch,
        );
        rt_call(
            cpu,
            HostCall::new(nn, &[]).expect("nnMain"),
            dispatch::dispatch,
        );
    }
}

fn reserved() -> (SharedSpace, u64) {
    reserved_code(&[])
}

pub(crate) fn reserved_code(words: &[u32]) -> (SharedSpace, u64) {
    let base = MODULE_WINDOW_BASE.get();
    let mut space = AddressSpace::unreserved();
    space
        .reserve(
            &[Range {
                base: MODULE_WINDOW_BASE,
                size: 2 * PAGE_SIZE,
            }],
            None,
            0,
        )
        .expect("guest map");
    let (image, mut bytes, flag) = image_at(base);
    for (word, slot) in words.iter().zip(bytes.chunks_exact_mut(4)) {
        slot.copy_from_slice(&word.to_le_bytes());
    }
    space.install_image(image, &bytes).expect("install");
    (Arc::new(Mutex::new(space)), flag)
}

#[test]
fn start_runs_dt_init_then_enters_nnmain() {
    let _hold = lock();
    let (space, flag) = reserved();
    let base = MODULE_WINDOW_BASE.get();
    let init = base + 0x80;
    let nnmain = base + 0x100;
    let start = base + 0x180;
    let mut scheduled = schedule::schedule(&space).expect("schedule");
    assert_ne!(scheduled.cpu.sp, 0);
    let plan = Plan {
        start,
        nnmain,
        modules: vec![ModuleInit {
            name: "main",
            init,
            ctor_flag: flag,
        }],
    };
    let bodies = [
        (init, dt_init as cpu::GuestFn),
        (nnmain, nn_main as cpu::GuestFn),
        (start, start_body as cpu::GuestFn),
    ];
    let outcome = enter::enter(&space, &mut scheduled, plan, &bodies).expect("entry");
    assert!(outcome.inits_done);
    assert!(outcome.nnmain_entered);
    assert_eq!(outcome.fault, BootFault::StartReturned);
    let mut state = [0u8; 4];
    space
        .lock()
        .unwrap()
        .read(GuestAddr::new(flag), &mut state)
        .unwrap();
    assert_eq!(u32::from_le_bytes(state), 2);
}

#[test]
fn a_missing_lifted_body_names_start() {
    let _hold = lock();
    let (space, flag) = reserved();
    let base = MODULE_WINDOW_BASE.get();
    let mut scheduled = schedule::schedule(&space).expect("schedule");
    let plan = Plan {
        start: base + 0x180,
        nnmain: base + 0x100,
        modules: vec![ModuleInit {
            name: "main",
            init: base + 0x80,
            ctor_flag: flag,
        }],
    };
    let outcome = enter::enter(&space, &mut scheduled, plan, &[]).expect("entry");
    assert!(!outcome.inits_done);
    assert!(!outcome.nnmain_entered);
    match outcome.fault {
        BootFault::NoBody { ref what, addr } => {
            assert_eq!(what, "nn::init::Start");
            assert_eq!(addr, base + 0x180);
        }
        other => panic!("expected a missing body, got {other}"),
    }
}

extern "C" fn shared_contract_body(cpu: *mut cpu::Cpu) {
    let cpu = unsafe { &mut *cpu };
    let kernel = active::with_rest(|rest| rest.kernel);
    let tlr_handle = unsafe { (*kernel).read_u32(cpu.tpidrro + kernel::TLR_HANDLE) }.unwrap();
    let mut handle = [0; 4];
    active::with_space(|space| {
        space.read(
            GuestAddr::new(cpu.tpidrro + kernel::TLR_HANDLE),
            &mut handle,
        )
    })
    .unwrap();
    assert_eq!(u32::from_le_bytes(handle), tlr_handle);

    // x0 is not a destination pointer for SetHeapSize. A bogus old x0 must
    // neither be dereferenced nor receive a copied base address.
    cpu.x[0] = u64::MAX;
    cpu.x[1] = 2 << 20;
    crate::svc::execute(cpu, 0, 1).unwrap();
    assert_eq!(cpu.x[0], 0);
    let heap = cpu.x[1];
    active::with_space(|space| space.write(GuestAddr::new(heap), &0xabcdu32.to_le_bytes()))
        .unwrap();
    assert_eq!(unsafe { (*kernel).read_u32(heap) }.unwrap(), 0xabcd);

    // QueryMemory must describe the actual committed main stack, not a hole
    // inferred from the heap layout.
    cpu.x[0] = cpu.sp - 0x80;
    cpu.x[2] = cpu.sp - 16;
    crate::svc::execute(cpu, 0, 6).unwrap();
    let mut state = [0; 4];
    active::with_space(|space| space.read(GuestAddr::new(cpu.sp - 0x80 + 16), &mut state)).unwrap();
    assert_eq!(u32::from_le_bytes(state), memory::MemoryState::Stack as u32);

    crate::svc::execute(cpu, 0, 0x45).unwrap();
    let (writable, readable) = (cpu.x[1], cpu.x[2]);
    cpu.x[0] = writable;
    crate::svc::execute(cpu, 0, 0x11).unwrap();
    active::with_space(|space| {
        space.write(GuestAddr::new(cpu.sp - 8), &(readable as u32).to_le_bytes())
    })
    .unwrap();
    cpu.x[..4].copy_from_slice(&[0, cpu.sp - 8, 1, 0]);
    crate::svc::execute(cpu, 0, 0x18).unwrap();
    assert_eq!(&cpu.x[..2], &[0, 0]);

    // A parked main SVC must retain this native continuation and resume.
    cpu.x[0] = 2_000_000;
    crate::svc::execute(cpu, 0, 0x0b).unwrap();

    active::with_space(|space| space.write(GuestAddr::new(heap), b"sm:\0")).unwrap();
    cpu.x[1] = heap;
    crate::svc::execute(cpu, 0, 0x1f).unwrap();
    let first = cpu.x[1];
    cpu.x[1] = heap;
    crate::svc::execute(cpu, 0, 0x1f).unwrap();
    let second = cpu.x[1];
    assert_ne!(first, second);
    let msg = cpu.sp - 0x200;
    let mut register_client = [0; ipc::IPC_MSG_BYTES];
    register_client[..4].copy_from_slice(&16u32.to_le_bytes());
    active::with_space(|space| space.write(GuestAddr::new(msg), &register_client)).unwrap();
    cpu.x[..3].copy_from_slice(&[msg, ipc::IPC_MSG_BYTES as u64, first]);
    crate::svc::execute(cpu, 0, 0x22).unwrap();
    assert_eq!(cpu.x[0], 0);
    assert_eq!(
        active::with_rest(|rest| rest.ipc.as_ref().unwrap().sessions_live()),
        2
    );
    cpu.x[0] = first;
    crate::svc::execute(cpu, 0, 0x16).unwrap();
    assert_eq!(
        active::with_rest(|rest| rest.ipc.as_ref().unwrap().sessions_live()),
        1
    );
}

#[test]
fn native_guest_calls_share_memory_and_kernel_handles() {
    let _hold = lock();
    let (space, flag) = reserved();
    let base = MODULE_WINDOW_BASE.get();
    let mut scheduled = schedule::schedule(&space).unwrap();
    let plan = Plan {
        start: base + 0x180,
        nnmain: base + 0x100,
        modules: vec![ModuleInit {
            name: "main",
            init: base + 0x80,
            ctor_flag: flag,
        }],
    };
    let outcome = enter::enter(
        &space,
        &mut scheduled,
        plan,
        &[(base + 0x180, shared_contract_body as cpu::GuestFn)],
    )
    .unwrap();
    assert_eq!(outcome.fault, BootFault::StartReturned);
    assert!(!outcome.nnmain_entered);
}
