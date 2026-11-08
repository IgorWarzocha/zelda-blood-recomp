//! Register state while a host function is on the stack.
//!
//! The library crate forbids unsafe code, so the read of `Cpu` from a
//! `GuestFn` lives here.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use cpu::Cpu;
use host_cb::{CallArgs, GuestAddr, HostRegistry};

static GATE: Mutex<()> = Mutex::new(());

static X0: AtomicU64 = AtomicU64::new(0);
static X1: AtomicU64 = AtomicU64::new(0);
static X30: AtomicU64 = AtomicU64::new(0);
static PC: AtomicU64 = AtomicU64::new(0);
static SP: AtomicU64 = AtomicU64::new(0);

extern "C" fn capture(cpu: *mut Cpu) {
    unsafe {
        let cpu = &*cpu;
        X0.store(cpu.x[0], Ordering::Relaxed);
        X1.store(cpu.x[1], Ordering::Relaxed);
        X30.store(cpu.x[30], Ordering::Relaxed);
        PC.store(cpu.pc, Ordering::Relaxed);
        SP.store(cpu.sp, Ordering::Relaxed);
    }
}

fn fresh_cpu() -> Cpu {
    Cpu {
        x: [0; 32],
        sp: 0,
        pc: 0,
        nzcv: 0,
        tpidr: 0,
        tpidrro: 0,
        excl_addr: 0,
        excl_val: 0,
        thread: std::ptr::null_mut(),
        fpcr: 0,
        fpsr: 0,
        excl_val_hi: 0,
        guest_jumps: std::ptr::null_mut(),
        _pad: [0; 160],
        v: [0; 32],
    }
}

#[test]
fn the_host_function_sees_the_sentinel_and_the_arguments() {
    let _gate = GATE.lock().unwrap_or_else(|poison| poison.into_inner());
    let registry = HostRegistry::new();
    let slot = registry.register("sym", capture).unwrap();
    let mut cpu = fresh_cpu();
    cpu.x[0] = 99;
    cpu.x[30] = 0x11;
    cpu.pc = 0x22;
    cpu.sp = 0x1000;
    let result = registry
        .call_guest(&mut cpu, slot.get(), CallArgs::new(&[7, 8]).unwrap())
        .unwrap();

    assert_eq!(X0.load(Ordering::Relaxed), 7);
    assert_eq!(X1.load(Ordering::Relaxed), 8);
    assert_eq!(X30.load(Ordering::Relaxed), GuestAddr::RETURN_TO_HOST.get());
    assert_eq!(PC.load(Ordering::Relaxed), slot.get().get());
    assert_eq!(SP.load(Ordering::Relaxed), 0x1000);
    assert_eq!(result, 7);
    assert_eq!(cpu.x[30], 0x11);
    assert_eq!(cpu.pc, 0x22);
    assert_eq!(cpu.sp, 0x1000);
}

#[test]
fn call_original_points_pc_at_the_guest_definition() {
    let _gate = GATE.lock().unwrap_or_else(|poison| poison.into_inner());
    let registry = HostRegistry::new();
    let original = GuestAddr::new(0x80);
    registry.register_host(original, capture).unwrap();
    let slot = registry
        .register_observer("obs", capture, original)
        .unwrap();
    registry.seal().unwrap();
    let mut cpu = fresh_cpu();
    cpu.pc = slot.get().get();
    cpu.x[0] = 5;
    cpu.x[1] = 6;
    cpu.x[30] = 0x11;
    cpu.sp = 0x1000;
    assert_eq!(registry.call_original(&mut cpu).unwrap(), 5);

    assert_eq!(PC.load(Ordering::Relaxed), original.get());
    assert_eq!(X30.load(Ordering::Relaxed), GuestAddr::RETURN_TO_HOST.get());
    assert_eq!(X0.load(Ordering::Relaxed), 5);
    assert_eq!(X1.load(Ordering::Relaxed), 6);
    assert_eq!(SP.load(Ordering::Relaxed), 0x1000);
    assert_eq!(cpu.pc, slot.get().get());
    assert_eq!(cpu.x[30], 0x11);
    assert_eq!(cpu.sp, 0x1000);
}
