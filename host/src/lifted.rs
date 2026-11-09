//! Diagnostic instruction runner, not compiled guest execution.
//!
//! Calls and returns use the architectural LR and guest stack. Host callbacks
//! return across their explicit dispatch boundary. Unknown operations fail.

use lifter::{Insn, Lifter, SimdLowering};
use memory::GuestAddr;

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
pub(crate) enum Flow {
    Next,
    /// A worker used its slice. `cpu.pc` names the next instruction.
    Slice,
}

pub(crate) extern "C" fn enter(cpu: *mut cpu::Cpu) {
    if cpu.is_null() {
        return;
    }
    if let Err(err) = drive(cpu) {
        active::with_rest(|rest| {
            if rest.error.is_none() {
                rest.error = Some(err);
            }
        });
    }
}

pub(crate) fn drive_worker(cpu: *mut cpu::Cpu) -> Result<Flow, BootFault> {
    crate::guest_run::set_flat(true);
    let result = drive(cpu);
    crate::guest_run::set_flat(false);
    result
}

fn drive(cpu: *mut cpu::Cpu) -> Result<Flow, BootFault> {
    let lifter = Lifter::new(SimdLowering::C);
    let flat = crate::guest_run::flat();
    let budget = if flat { 8_000 } else { STEPS };
    // SAFETY: the entry or worker owns this live CPU register file.
    let mut pc = unsafe { (*cpu).pc };
    for step in 0..budget {
        if pc == guest_fn::RT_RET_HOST {
            return Ok(Flow::Next);
        }
        if pc == active::with_rest(|rest| rest.nnmain) {
            return Err(BootFault::NoBody {
                what: "nnMain".to_string(),
                addr: pc,
            });
        }
        if !flat && step % 1024 == 0 {
            crate::guest_run::slice()?;
        }
        unsafe { (*cpu).pc = pc };
        match lift_at(&lifter, pc)? {
            Insn::Op { code } => {
                apply_op(cpu, pc, &code)?;
                pc = pc.wrapping_add(4);
                if flat && crate::guest_run::take_yield() {
                    unsafe { (*cpu).pc = pc };
                    return Ok(Flow::Slice);
                }
            }
            Insn::Bl { target } => {
                unsafe { (*cpu).x[30] = pc.wrapping_add(4) };
                pc = branch(cpu, target)?;
            }
            Insn::Blr { target } => {
                // Resolve before writing LR: BLR x30 is a valid instruction.
                let dest = reg(cpu, pc, &target)?;
                unsafe { (*cpu).x[30] = pc.wrapping_add(4) };
                pc = branch(cpu, dest)?;
            }
            Insn::B { target } => pc = branch(cpu, target)?,
            Insn::Br { target } => pc = branch(cpu, reg(cpu, pc, &target)?)?,
            Insn::BCond { target, cond } => {
                pc = if crate::lifted_op::condition(cpu, pc, &cond)? {
                    target
                } else {
                    pc.wrapping_add(4)
                };
            }
            Insn::Ret => pc = unsafe { (*cpu).x[30] },
            Insn::Trap { .. } | Insn::Asm(_) => return Err(BootFault::Lift { pc }),
        }
    }
    unsafe { (*cpu).pc = pc };
    if flat {
        Ok(Flow::Slice)
    } else {
        Err(BootFault::Lift { pc })
    }
}

fn branch(cpu: *mut cpu::Cpu, target: u64) -> Result<u64, BootFault> {
    let registry = active::registry_ptr();
    // SAFETY: the active registry outlives the call and holds no boot borrow.
    if unsafe {
        (*registry)
            .lookup(host_cb::GuestAddr::new(target))
            .is_some()
    } {
        unsafe { (*cpu).pc = target };
        // This is a guest call, so preserve its LR rather than replacing it
        // with the host-to-guest return sentinel via rt_call.
        dispatch::dispatch(cpu);
        if let Some(err) = active::with_rest(|rest| rest.error.clone()) {
            return Err(err);
        }
        return Ok(unsafe { (*cpu).x[30] });
    }
    Ok(target)
}

fn apply_op(cpu: *mut cpu::Cpu, pc: u64, code: &str) -> Result<(), BootFault> {
    if let Some(rest) = code.strip_prefix("rt_svc(c, ") {
        crate::svc::invoke(cpu, pc, rest)
    } else {
        crate::lifted_op::apply(cpu, pc, code)
    }
}

fn lift_at(lifter: &Lifter, pc: u64) -> Result<Insn, BootFault> {
    let mut buf = [0; 4];
    active::with_space(|space| space.read(GuestAddr::new(pc), &mut buf))
        .map_err(|detail| BootFault::Memory { detail })?;
    lifter
        .lift(u32::from_le_bytes(buf), pc)
        .map_err(|_| BootFault::Lift { pc })
}

fn reg(cpu: *mut cpu::Cpu, pc: u64, text: &str) -> Result<u64, BootFault> {
    let digits = text
        .split_once("c->x[")
        .map(|(_, rest)| rest)
        .unwrap_or(text);
    let end = digits
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(digits.len());
    let index: usize = digits[..end].parse().map_err(|_| BootFault::Lift { pc })?;
    if index >= 31 {
        return Err(BootFault::Lift { pc });
    }
    // SAFETY: checked architectural register index in the live CPU.
    Ok(unsafe { (*cpu).x[index] })
}
