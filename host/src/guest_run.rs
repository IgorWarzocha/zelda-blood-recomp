//! Cooperative threads for the diagnostic instruction runner.
//!
//! State belongs to one boot. The kernel owns scheduling and wait results; this
//! module retains CPU registers while a guest SVC is parked.
//! This is not the native compiled-guest execution backend.

use std::collections::HashMap;
use std::time::Instant;

use kernel::{Phase, ThreadId};

use crate::active;
use crate::fault::BootFault;
use crate::lifted::{self, Flow};

#[derive(Default)]
pub(crate) struct State {
    busy: bool,
    flat: bool,
    yielding: bool,
    paused: HashMap<ThreadId, Paused>,
    started: Option<Instant>,
}

struct Paused {
    cpu: cpu::Cpu,
    at_svc: bool,
    finished: bool,
}

pub(crate) fn flat() -> bool {
    active::with_rest(|rest| rest.runner.flat)
}

pub(crate) fn set_flat(flat: bool) {
    active::with_rest(|rest| rest.runner.flat = flat);
}

pub(crate) fn request_yield() {
    active::with_rest(|rest| rest.runner.yielding = true);
}

pub(crate) fn take_yield() -> bool {
    active::with_rest(|rest| std::mem::take(&mut rest.runner.yielding))
}

/// Run a bounded slice of each other runnable thread, without re-entry.
pub(crate) fn slice() -> Result<(), BootFault> {
    let busy = active::with_rest(|rest| std::mem::replace(&mut rest.runner.busy, true));
    if busy {
        return Ok(());
    }
    let result = run_others();
    active::with_rest(|rest| rest.runner.busy = false);
    result
}

fn run_others() -> Result<(), BootFault> {
    let (kernel, main, now) = active::with_rest(|rest| {
        let started = rest.runner.started.get_or_insert_with(Instant::now);
        (
            rest.kernel,
            rest.thread,
            started.elapsed().as_nanos().min(u64::MAX as u128) as u64,
        )
    });
    if kernel.is_null() {
        return Err(BootFault::Lift { pc: 0 });
    }
    // SAFETY: the active boot kernel lives for the entire runner invocation.
    unsafe { (*kernel).advance_to(now) }.map_err(|detail| BootFault::Kernel { pc: 0, detail })?;
    let ready: Vec<_> = unsafe { &*kernel }
        .threads
        .threads
        .iter()
        .filter(|thread| thread.started && !thread.is_main && !thread.exited)
        .map(|thread| (thread.id, thread.phase, cpu_for(thread)))
        .collect();
    for (id, phase, cpu) in ready {
        if id != main {
            step(main, id, phase, cpu)?;
        }
    }
    Ok(())
}

fn step(main: ThreadId, id: ThreadId, phase: Phase, cpu: cpu::Cpu) -> Result<(), BootFault> {
    let mut paused = active::with_rest(|rest| rest.runner.paused.remove(&id)).unwrap_or(Paused {
        cpu,
        at_svc: false,
        finished: false,
    });
    if paused.finished {
        return store(id, paused);
    }
    // Routing a resumed SVC must see the resumed thread, not the main thread.
    active::with_rest(|rest| rest.thread = id);
    let result = run_thread(id, phase, &mut paused);
    active::with_rest(|rest| rest.thread = main);
    store(id, paused)?;
    result
}

fn run_thread(id: ThreadId, phase: Phase, paused: &mut Paused) -> Result<(), BootFault> {
    if paused.at_svc {
        match poll_svc(id, paused)? {
            Poll::Waiting => return Ok(()),
            Poll::Done => {
                paused.finished = true;
                return Ok(());
            }
            Poll::Ready => {}
        }
    } else if phase != Phase::Running {
        return Ok(());
    }
    active::with_rest(|rest| rest.runner.yielding = false);
    let result = lifted::drive_worker(&mut paused.cpu);
    match result {
        Err(BootFault::Parked { .. }) => paused.at_svc = true,
        Err(BootFault::Stopped {
            stop: kernel::Stop::Thread,
            ..
        })
        | Ok(Flow::Next) => {
            paused.finished = true;
            paused.at_svc = false;
        }
        Err(err) => return Err(err),
        Ok(Flow::Slice) => paused.at_svc = false,
    }
    Ok(())
}

enum Poll {
    Waiting,
    Ready,
    Done,
}

fn poll_svc(id: ThreadId, paused: &mut Paused) -> Result<Poll, BootFault> {
    let pc = paused.cpu.pc;
    let mut regs = kernel::Registers { x: [0; 31], pc };
    regs.x.copy_from_slice(&paused.cpu.x[..31]);
    let kernel = active::with_rest(|rest| rest.kernel);
    if kernel.is_null() {
        return Err(BootFault::Lift { pc });
    }
    // SAFETY: the active boot owns the kernel; no borrow survives `poll`.
    let step = unsafe { (*kernel).poll(id, &mut regs) }
        .map_err(|detail| BootFault::Kernel { pc, detail })?;
    match step {
        kernel::SvcStep::Parked => Ok(Poll::Waiting),
        kernel::SvcStep::Stopped(kernel::Stop::Thread) => Ok(Poll::Done),
        kernel::SvcStep::Stopped(stop) => Err(BootFault::Stopped { pc, stop }),
        kernel::SvcStep::Returned(handled) => {
            let mut word = [0; 4];
            active::with_space(|space| space.read(memory::GuestAddr::new(pc), &mut word))
                .map_err(|detail| BootFault::Memory { detail })?;
            let word = u32::from_le_bytes(word);
            if word & 0xffe0_001f != 0xd400_0001 {
                return Err(BootFault::Lift { pc });
            }
            let imm = (word >> 5) & 0xffff;
            crate::svc::route(handled, imm, &mut regs, paused.cpu.tpidrro, pc)?;
            paused.cpu.x[..31].copy_from_slice(&regs.x);
            paused.cpu.pc = pc.wrapping_add(4);
            paused.at_svc = false;
            Ok(Poll::Ready)
        }
    }
}

fn store(id: ThreadId, paused: Paused) -> Result<(), BootFault> {
    active::with_rest(|rest| rest.runner.paused.insert(id, paused));
    Ok(())
}

fn cpu_for(thread: &kernel::GuestThread) -> cpu::Cpu {
    let mut cpu = cpu::Cpu {
        x: [0; 32],
        sp: thread.stack_top,
        pc: thread.entry,
        nzcv: 0,
        tpidr: thread.tls,
        tpidrro: thread.tlr,
        excl_addr: u64::MAX,
        excl_val: 0,
        thread: std::ptr::null_mut(),
        fpcr: 0,
        fpsr: 0,
        excl_val_hi: 0,
        guest_jumps: std::ptr::null_mut(),
        _pad: [0; 160],
        v: [0; 32],
    };
    cpu.x[0] = thread.arg;
    cpu.x[30] = guest_fn::RT_RET_HOST;
    cpu
}
