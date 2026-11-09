//! Release stores and the local exclusive monitor.
//!
//! One guest thread runs at a time, so a release store is an ordinary store.
//! `ldx` arms the monitor and `stx` stores only while that address is still armed.

use crate::fault::BootFault;
use crate::lifted_expr::{self, eval};
use crate::lifted_op::{self, read_width, write_width};

pub(crate) fn statement(cpu: *mut cpu::Cpu, pc: u64, code: &str) -> Option<Result<(), BootFault>> {
    if let Some(rest) = code.strip_prefix("stl") {
        return Some(release_store(cpu, pc, rest));
    }
    if code.contains("stx") && code.contains("uint32_t st") {
        return Some(exclusive_store(cpu, pc, code));
    }
    None
}

pub(crate) fn load(cpu: *mut cpu::Cpu, expr: &str) -> Option<Option<u64>> {
    for (name, width) in [("lda8", 1), ("lda16", 2), ("lda32", 4), ("lda64", 8)] {
        if let Some(args) = lifted_expr::call_span(expr, name) {
            return Some(read_width(eval(cpu, args.trim())?, width).ok());
        }
    }
    for (name, width) in [("ldx8", 1), ("ldx16", 2), ("ldx32", 4), ("ldx64", 8)] {
        if let Some(args) = lifted_expr::call_span(expr, name) {
            let addr_text = args.split(',').nth(1)?.trim();
            let addr = eval(cpu, addr_text)?;
            let value = read_width(addr, width).ok()?;
            unsafe {
                (*cpu).excl_addr = addr;
                (*cpu).excl_val = value;
            }
            return Some(Some(value));
        }
    }
    None
}

fn release_store(cpu: *mut cpu::Cpu, pc: u64, rest: &str) -> Result<(), BootFault> {
    let (width, rest) = width_args(rest).ok_or(BootFault::Lift { pc })?;
    let inner = rest
        .trim()
        .strip_prefix('(')
        .and_then(|text| text.strip_suffix(';'))
        .and_then(|text| text.strip_suffix(')'))
        .ok_or(BootFault::Lift { pc })?;
    let (addr_text, value_text) = inner.split_once(',').ok_or(BootFault::Lift { pc })?;
    let addr = lifted_op::value(cpu, pc, addr_text)?;
    let data = lifted_op::value(cpu, pc, value_text)?;
    write_width(addr, width, data)
}

fn exclusive_store(cpu: *mut cpu::Cpu, pc: u64, code: &str) -> Result<(), BootFault> {
    let rest = code.split("stx").nth(1).ok_or(BootFault::Lift { pc })?;
    let (width, rest) = width_args(rest).ok_or(BootFault::Lift { pc })?;
    let args = rest
        .trim()
        .strip_prefix('(')
        .and_then(|text| text.split(')').next())
        .ok_or(BootFault::Lift { pc })?;
    let mut parts = args.split(',');
    let _cpu_arg = parts.next();
    let addr = lifted_op::value(cpu, pc, parts.next().ok_or(BootFault::Lift { pc })?)?;
    let data = lifted_op::value(cpu, pc, parts.next().ok_or(BootFault::Lift { pc })?)?;
    let armed = unsafe { (*cpu).excl_addr } == addr;
    if armed {
        write_width(addr, width, data)?;
        unsafe { (*cpu).excl_addr = u64::MAX };
    }
    let dest = lifted_op::x_list(code)
        .last()
        .copied()
        .ok_or(BootFault::Lift { pc })?;
    unsafe { (*cpu).x[dest] = u64::from(!armed) };
    Ok(())
}

fn width_args(rest: &str) -> Option<(u32, &str)> {
    for (mark, width) in [("8", 1u32), ("16", 2), ("32", 4), ("64", 8)] {
        if let Some(rest) = rest.strip_prefix(mark) {
            return Some((width, rest));
        }
    }
    None
}
