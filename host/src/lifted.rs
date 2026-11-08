//! Native body for `nn::init::Start`.
//!
//! The body is the instructions at Start's guest address, lifted with the
//! crate lifter and applied to the scheduled register file. A direct call
//! whose target is itself a straight lifted sequence is followed. Any other
//! guest function without a body returns to Start. The call that reaches
//! `nnMain` ends Start; `nnMain` does not return.

use guest_fn::{rt_call, HostCall};
use memory::GuestAddr;

use lifter::{Insn, Lifter, SimdLowering};

use crate::active;
use crate::dispatch;
use crate::fault::BootFault;

const STEPS: u32 = 48;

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
    if let Err(err) = drive(cpu, pc, true) {
        active::with_rest(|rest| {
            if rest.error.is_none() {
                rest.error = Some(err);
            }
        });
    }
}

fn drive(cpu: *mut cpu::Cpu, mut pc: u64, strict: bool) -> Result<Flow, BootFault> {
    let lifter = Lifter::new(SimdLowering::C);
    for _ in 0..STEPS {
        let insn = lift_at(&lifter, pc)?;
        match insn {
            Insn::Op { code } => apply(cpu, pc, &code)?,
            Insn::Bl { target } => {
                if transfer(cpu, target)? == Flow::Stop {
                    return Ok(Flow::Stop);
                }
            }
            Insn::B { target } => return transfer(cpu, target),
            Insn::Blr { target } => {
                let dest = reg(cpu, pc, &target)?;
                if transfer(cpu, dest)? == Flow::Stop {
                    return Ok(Flow::Stop);
                }
            }
            Insn::Br { target } => {
                let dest = reg(cpu, pc, &target)?;
                return transfer(cpu, dest);
            }
            Insn::Ret => return Ok(Flow::Next),
            Insn::Trap { .. } => {
                if strict {
                    return Err(BootFault::Lift { pc });
                }
                return Ok(Flow::Next);
            }
            Insn::Asm(_) | Insn::BCond { .. } => return Err(BootFault::Lift { pc }),
        }
        pc = pc.wrapping_add(4);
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
    if straight(target) {
        return match drive(cpu, target, false) {
            Ok(flow) => Ok(flow),
            Err(BootFault::Lift { .. }) => {
                note_skipped(target);
                Ok(Flow::Next)
            }
            Err(err) => Err(err),
        };
    }
    note_skipped(target);
    Ok(Flow::Next)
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

fn straight(pc: u64) -> bool {
    let lifter = Lifter::new(SimdLowering::C);
    let mut at = pc;
    for _ in 0..STEPS {
        let Ok(insn) = lift_at(&lifter, at) else {
            return false;
        };
        match insn {
            Insn::Ret | Insn::B { .. } | Insn::Br { .. } | Insn::Trap { .. } => return true,
            Insn::Op { code } if effect(&code).is_some() => {}
            Insn::Bl { .. } | Insn::Blr { .. } => {}
            _ => return false,
        }
        at = at.wrapping_add(4);
    }
    false
}

fn note_skipped(target: u64) {
    eprintln!("host: no native body for guest function at {target:#x}; Start continued");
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

fn read_u64(addr: u64) -> Result<u64, BootFault> {
    let mut buf = [0u8; 8];
    active::with_space(|space| space.read(GuestAddr::new(addr), &mut buf))
        .map_err(|_| BootFault::Lift { pc: addr })?;
    Ok(u64::from_le_bytes(buf))
}

fn write_u64(addr: u64, value: u64) -> Result<(), BootFault> {
    active::with_space(|space| space.write(GuestAddr::new(addr), &value.to_le_bytes()))
        .map_err(|_| BootFault::Lift { pc: addr })
}

fn reg(cpu: *mut cpu::Cpu, pc: u64, text: &str) -> Result<u64, BootFault> {
    let index = x_index(text).ok_or(BootFault::Lift { pc })?;
    // SAFETY: `cpu` is the live register file. The index came from `c->x[n]`.
    Ok(unsafe { (*cpu).x[index] })
}

fn apply(cpu: *mut cpu::Cpu, pc: u64, code: &str) -> Result<(), BootFault> {
    let effect = effect(code).ok_or(BootFault::Lift { pc })?;
    // SAFETY: `cpu` is the live register file for this instruction.
    let cpu = unsafe { &mut *cpu };
    match effect {
        Effect::Hint => {}
        Effect::MovReg { dst, src } => cpu.x[dst] = cpu.x[src],
        Effect::MovImm { dst, imm } => cpu.x[dst] = imm,
        Effect::AddSp { dst, off } => cpu.x[dst] = cpu.sp.wrapping_add(off),
        Effect::AddReg { dst, src, off } => cpu.x[dst] = cpu.x[src].wrapping_add(off),
        Effect::Stack {
            base_off,
            update_sp,
            stores,
        } => {
            let ea = cpu.sp.wrapping_add(base_off as u64);
            for (disp, index) in stores {
                write_u64(ea.wrapping_add(disp), cpu.x[index])?;
            }
            if update_sp {
                cpu.sp = ea;
            }
        }
        Effect::Load { base, off, dst } => {
            let addr = cpu.x[base].wrapping_add(off);
            cpu.x[dst] = read_u64(addr)?;
        }
    }
    Ok(())
}

enum Effect {
    Hint,
    MovReg {
        dst: usize,
        src: usize,
    },
    MovImm {
        dst: usize,
        imm: u64,
    },
    AddSp {
        dst: usize,
        off: u64,
    },
    AddReg {
        dst: usize,
        src: usize,
        off: u64,
    },
    Stack {
        base_off: i64,
        update_sp: bool,
        stores: Vec<(u64, usize)>,
    },
    Load {
        base: usize,
        off: u64,
        dst: usize,
    },
}

fn effect(code: &str) -> Option<Effect> {
    let code = code.trim();
    if code.contains("hint") {
        return Some(Effect::Hint);
    }
    if let Some(rest) = code.strip_prefix("c->x[") {
        return assign(rest);
    }
    if code.starts_with('{') {
        return block(code);
    }
    None
}

fn assign(rest: &str) -> Option<Effect> {
    let (dst, rhs) = rest.split_once("] = (uint64_t)(")?;
    let dst = dst.parse().ok()?;
    let rhs = rhs.strip_suffix(");")?;
    if let Some(src) = rhs.strip_prefix("0ull | c->x[") {
        let src = src.strip_suffix(']')?.parse().ok()?;
        return Some(Effect::MovReg { dst, src });
    }
    if let Some(off) = rhs.strip_prefix("c->sp + ") {
        return Some(Effect::AddSp {
            dst,
            off: number(off)?,
        });
    }
    if let Some(rest) = rhs.strip_prefix("c->x[") {
        let (src, off) = rest.split_once("] + ")?;
        return Some(Effect::AddReg {
            dst,
            src: src.parse().ok()?,
            off: number(off)?,
        });
    }
    Some(Effect::MovImm {
        dst,
        imm: number(rhs)?,
    })
}

fn block(code: &str) -> Option<Effect> {
    let ea = code.split_once("ea = ")?.1;
    if let Some(rest) = ea.strip_prefix("c->x[") {
        let (base, rest) = rest.split_once("] + ")?;
        let off = number(rest.split_once(';')?.0)?;
        let dst = x_index(rest.split_once("c->x[")?.1)?;
        return Some(Effect::Load {
            base: base.parse().ok()?,
            off,
            dst,
        });
    }
    let (base, rest) = if let Some(rest) = ea.strip_prefix("c->sp - ") {
        let (text, rest) = rest.split_once(';')?;
        (-i64::try_from(number(text)?).ok()?, rest)
    } else if let Some(rest) = ea.strip_prefix("c->sp + ") {
        let (text, rest) = rest.split_once(';')?;
        (i64::try_from(number(text)?).ok()?, rest)
    } else {
        return None;
    };
    let mut stores = Vec::new();
    for piece in rest.split("ST64(").skip(1) {
        let disp = if piece.starts_with("ea,") {
            0
        } else if piece.starts_with("ea + ") {
            number(piece.split_once(',')?.0.trim_start_matches("ea + "))?
        } else {
            return None;
        };
        stores.push((disp, x_index(piece)?));
    }
    if stores.is_empty() {
        return None;
    }
    Some(Effect::Stack {
        base_off: base,
        update_sp: code.contains("c->sp = ea"),
        stores,
    })
}

fn x_index(text: &str) -> Option<usize> {
    let digits = text
        .split_once("c->x[")
        .map(|(_, rest)| rest)
        .unwrap_or(text);
    let end = digits.find(|ch: char| !ch.is_ascii_digit())?;
    digits[..end].parse().ok()
}

fn number(text: &str) -> Option<u64> {
    let text = text.trim().trim_end_matches("ull").trim_end_matches('u');
    if let Some(hex) = text.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).ok()
    } else {
        text.parse().ok()
    }
}
