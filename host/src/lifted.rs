//! Native bodies for `nn::init::Start` and the guest calls it must run.
//!
//! Instructions come from the mapped image and are lifted one word at a time.
//! Branches stay inside the function. A call the lifter cannot apply stops at
//! that instruction. Reaching `nnMain` ends Start.

use guest_fn::{HostCall, rt_call};
use memory::GuestAddr;

use lifter::{Insn, Lifter, SimdLowering};

use crate::active;
use crate::dispatch;
use crate::fault::BootFault;

const STEPS: u32 = 2_000_000;

const REQUIRED: [u64; 6] = [
    0x7005_36f7_20,
    0x7005_977e_60,
    0x7005_3351_30,
    0x7002_60bb_10,
    0x7001_2177_e0,
    0x7005_0000_40,
];

pub(crate) fn required(body: cpu::GuestFn) -> [(u64, cpu::GuestFn); 6] {
    REQUIRED.map(|addr| (addr, body))
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Flow {
    Next,
    Stop,
}

pub(crate) extern "C" fn enter(cpu: *mut cpu::Cpu) {
    if cpu.is_null() {
        return;
    }
    // SAFETY: `rt_call` passes the exclusive register file for this entry.
    let pc = unsafe { (*cpu).pc };
    if let Err(err) = drive(cpu, pc, pc, true) {
        active::with_rest(|rest| {
            if rest.error.is_none() {
                rest.error = Some(err);
            }
        });
    }
}

fn drive(cpu: *mut cpu::Cpu, entry: u64, mut pc: u64, strict: bool) -> Result<Flow, BootFault> {
    let lifter = Lifter::new(SimdLowering::C);
    for _ in 0..STEPS {
        let insn = lift_at(&lifter, pc)?;
        match insn {
            Insn::Op { code } => match apply_op(cpu, pc, &code) {
                Ok(()) => pc = pc.wrapping_add(4),
                Err(err) => {
                    eprintln!("host: lifted instruction at {pc:#x} was not applied: {code}");
                    return Err(err);
                }
            },
            Insn::Bl { target } => {
                if transfer(cpu, target)? == Flow::Stop {
                    return Ok(Flow::Stop);
                }
                pc = pc.wrapping_add(4);
            }
            Insn::B { target } => {
                if in_body(entry, target) {
                    pc = target;
                } else if transfer(cpu, target)? == Flow::Stop {
                    return Ok(Flow::Stop);
                } else {
                    return Ok(Flow::Next);
                }
            }
            Insn::Blr { target } => {
                let dest = reg(cpu, pc, &target)?;
                if transfer(cpu, dest)? == Flow::Stop {
                    return Ok(Flow::Stop);
                }
                pc = pc.wrapping_add(4);
            }
            Insn::Br { target } => {
                let dest = reg(cpu, pc, &target)?;
                return transfer(cpu, dest);
            }
            Insn::BCond { target, cond } => {
                pc = if crate::lifted_op::condition(cpu, pc, &cond)? {
                    target
                } else {
                    pc.wrapping_add(4)
                };
            }
            Insn::Ret => return Ok(Flow::Next),
            Insn::Trap { .. } => {
                if strict {
                    return Err(BootFault::Lift { pc });
                }
                return Ok(Flow::Next);
            }
            Insn::Asm(_) => return Err(BootFault::Lift { pc }),
        }
    }
    Err(BootFault::Lift { pc })
}

fn transfer(cpu: *mut cpu::Cpu, target: u64) -> Result<Flow, BootFault> {
    let nnmain = active::with_rest(|rest| rest.nnmain);
    if target == nnmain {
        active::with_rest(|rest| rest.nnmain_entered = true);
        return Ok(Flow::Stop);
    }
    if linked(target) {
        return call_linked(cpu, target).map(|()| Flow::Next);
    }
    drive(cpu, target, target, false)
}

fn apply_op(cpu: *mut cpu::Cpu, pc: u64, code: &str) -> Result<(), BootFault> {
    if let Some(rest) = code.strip_prefix("rt_svc(c, ") {
        return supervisor(cpu, pc, rest);
    }
    crate::lifted_op::apply(cpu, pc, code)
}

fn supervisor(cpu: *mut cpu::Cpu, pc: u64, rest: &str) -> Result<(), BootFault> {
    let imm = rest
        .split(',')
        .next()
        .and_then(|text| {
            let text = text.trim().trim_end_matches("ull");
            if let Some(hex) = text.strip_prefix("0x") {
                u32::from_str_radix(hex, 16).ok()
            } else {
                text.parse().ok()
            }
        })
        .ok_or(BootFault::Lift { pc })?;
    let (kernel, thread) = active::with_rest(|rest| (rest.kernel, rest.thread));
    if kernel.is_null() {
        return Err(BootFault::Lift { pc });
    }
    let mut regs = kernel::Registers { x: [0; 31], pc };
    unsafe {
        regs.x.copy_from_slice(&(&(*cpu).x)[..31]);
        if imm == 0x18 {
            copy_wait_handles(kernel, &regs);
        }
        match (*kernel).call_svc(thread, imm, &mut regs) {
            Ok(kernel::SvcStep::Returned(kernel::SvcHandled::Routed(kernel::SvcOwner::Memory)))
                if imm == 0x06 =>
            {
                crate::query_svc::answer(&mut regs)?;
                (&mut (*cpu).x)[..31].copy_from_slice(&regs.x);
                Ok(())
            }
            Ok(kernel::SvcStep::Returned(kernel::SvcHandled::Routed(kernel::SvcOwner::Memory))) => {
                crate::memory_svc::answer(&mut regs, imm)?;
                (&mut (*cpu).x)[..31].copy_from_slice(&regs.x);
                Ok(())
            }
            Ok(kernel::SvcStep::Returned(kernel::SvcHandled::Routed(kernel::SvcOwner::Ipc)))
                if imm == 0x1f || imm == 0x21 =>
            {
                if imm == 0x1f {
                    crate::named_port::answer(&mut regs)?;
                } else {
                    crate::sync_request::answer(&mut regs, (*cpu).tpidrro)?;
                }
                (&mut (*cpu).x)[..31].copy_from_slice(&regs.x);
                Ok(())
            }
            Ok(kernel::SvcStep::Returned(_)) => {
                (&mut (*cpu).x)[..31].copy_from_slice(&regs.x);
                Ok(())
            }
            Ok(kernel::SvcStep::Parked) => {
                eprintln!("host: svc {imm:#x} at {pc:#x} parked the guest thread");
                Err(BootFault::Lift { pc })
            }
            Ok(kernel::SvcStep::Stopped(stop)) => {
                eprintln!("host: svc {imm:#x} at {pc:#x} stopped the guest ({stop:?})");
                Err(BootFault::Lift { pc })
            }
            Err(err) => {
                eprintln!("host: svc {imm:#x} at {pc:#x} is not handled ({err:?})");
                Err(BootFault::Lift { pc })
            }
        }
    }
}

fn copy_wait_handles(kernel: *mut kernel::Kernel, regs: &kernel::Registers) {
    let count = regs.x[2] as usize;
    let addr = regs.x[1];
    if count == 0 || count > 64 || crate::guest_words::in_kernel(addr) {
        return;
    }
    let mut buf = vec![0u8; count * 4];
    if active::with_space(|space| space.read(GuestAddr::new(addr), &mut buf)).is_err() {
        return;
    }
    for (index, chunk) in buf.chunks_exact(4).enumerate() {
        let word = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        // SAFETY: `kernel` is the live boot kernel. The borrow ends with this write.
        unsafe { (*kernel).write_u32(addr.wrapping_add(index as u64 * 4), word) };
    }
}

fn call_linked(cpu: *mut cpu::Cpu, target: u64) -> Result<(), BootFault> {
    let call = HostCall::new(target, &[]).map_err(|_| BootFault::Arguments)?;
    // SAFETY: `cpu` is the register file for this entry. `rt_call` returns
    // before the next lifted instruction reads it.
    unsafe { rt_call(&mut *cpu, call, dispatch::dispatch) };
    if let Some(err) = take_nobody() {
        eprintln!("host: {err}");
    }
    if active::with_rest(|rest| rest.error.is_some()) {
        return Err(BootFault::Lift { pc: target });
    }
    Ok(())
}

fn in_body(entry: u64, target: u64) -> bool {
    target >= entry && target < entry.saturating_add(0x8000)
}

fn take_nobody() -> Option<BootFault> {
    active::with_rest(|rest| match rest.error {
        Some(BootFault::NoBody { .. }) => rest.error.take(),
        _ => None,
    })
}

fn linked(addr: u64) -> bool {
    if active::with_rest(|rest| rest.bodies.contains_key(&addr)) {
        return true;
    }
    let registry = active::registry_ptr();
    // SAFETY: the registry stays live for this boot and is not mutably borrowed.
    unsafe { (*registry).lookup(host_cb::GuestAddr::new(addr)).is_some() }
}

fn lift_at(lifter: &Lifter, pc: u64) -> Result<Insn, BootFault> {
    let word = read_u32(pc)?;
    lifter.lift(word, pc).map_err(|_| BootFault::Lift { pc })
}

fn read_u32(pc: u64) -> Result<u32, BootFault> {
    let mut buf = [0u8; 4];
    active::with_space(|space| space.read(GuestAddr::new(pc), &mut buf))
        .map_err(|_| BootFault::Lift { pc })?;
    Ok(u32::from_le_bytes(buf))
}

fn reg(cpu: *mut cpu::Cpu, pc: u64, text: &str) -> Result<u64, BootFault> {
    let digits = text
        .split_once("c->x[")
        .map(|(_, rest)| rest)
        .unwrap_or(text);
    let end = digits
        .find(|ch: char| !ch.is_ascii_digit())
        .ok_or(BootFault::Lift { pc })?;
    let index: usize = digits[..end].parse().map_err(|_| BootFault::Lift { pc })?;
    // SAFETY: `cpu` is the live register file. The index came from `c->x[n]`.
    Ok(unsafe { (*cpu).x[index] })
}
