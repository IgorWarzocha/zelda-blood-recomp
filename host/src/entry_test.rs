//! Guest entry with native stand-ins for Start, DT_INIT, and nnMain.
//!
//! The stand-ins are not the game. They prove the host calls Start with the
//! main-thread handle and the rtld callbacks, that the second callback calls
//! DT_INIT, and that Start's call to nnMain is dispatched.

use std::sync::Mutex;

use guest_fn::{HostCall, rt_call};
use memory::{AddressSpace, GuestAddr, MODULE_WINDOW_BASE, ModuleImage, PAGE_SIZE, Range};

use crate::active;
use crate::dispatch;
use crate::enter;
use crate::fault::BootFault;
use crate::plan::{ModuleInit, Plan};
use crate::schedule;

static RESERVE: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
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
    active::with_space(|space| {
        space
            .write(GuestAddr::new(flag), &2u32.to_le_bytes())
            .expect("constructor flag is writable");
    });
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

fn reserved() -> (AddressSpace, u64) {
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
    let (image, bytes, flag) = image_at(base);
    space.install_image(image, &bytes).expect("install");
    (space, flag)
}

#[test]
fn start_runs_dt_init_then_enters_nnmain() {
    let _hold = lock();
    let (mut space, flag) = reserved();
    let base = MODULE_WINDOW_BASE.get();
    let init = base + 0x80;
    let nnmain = base + 0x100;
    let start = base + 0x180;
    let mut scheduled = schedule::schedule(&mut space).expect("schedule");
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
    let outcome = enter::enter(&mut space, &mut scheduled, plan, &bodies).expect("entry");
    assert!(outcome.inits_done);
    assert!(outcome.nnmain_entered);
    assert_eq!(outcome.fault, BootFault::StartReturned);
    let mut state = [0u8; 4];
    space.read(GuestAddr::new(flag), &mut state).unwrap();
    assert_eq!(u32::from_le_bytes(state), 2);
}

#[test]
fn a_missing_lifted_body_names_start() {
    let _hold = lock();
    let (mut space, flag) = reserved();
    let base = MODULE_WINDOW_BASE.get();
    let mut scheduled = schedule::schedule(&mut space).expect("schedule");
    let plan = Plan {
        start: base + 0x180,
        nnmain: base + 0x100,
        modules: vec![ModuleInit {
            name: "main",
            init: base + 0x80,
            ctor_flag: flag,
        }],
    };
    let outcome = enter::enter(&mut space, &mut scheduled, plan, &[]).expect("entry");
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
