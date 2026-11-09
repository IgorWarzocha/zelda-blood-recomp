//! Apply one lifted data-processing or memory statement.

use memory::GuestAddr;

use crate::active;
use crate::fault::BootFault;
use crate::lifted_expr::{cond_name, eval, split_top};

pub(crate) fn apply(cpu: *mut cpu::Cpu, pc: u64, code: &str) -> Result<(), BootFault> {
    let code = code.trim();
    // Sign and authenticate leave the pointer unchanged. This host does not insert PAC bits.
    if code == "/* pac */" {
        return Ok(());
    }
    if code.contains("hint") {
        return Ok(());
    }
    if code.contains("__atomic_thread_fence") {
        return Ok(());
    }
    if code.contains("__atomic_compare_exchange_n") {
        return compare_exchange(cpu, pc, code);
    }
    if code.contains("__atomic_load_n")
        || code.contains("__atomic_exchange_n")
        || code.contains("__atomic_fetch_")
    {
        return atomic_rmw(cpu, pc, code);
    }
    if let Some(done) = crate::exclusive::statement(cpu, pc, code) {
        return done;
    }
    if code.starts_with('{') {
        return block(cpu, pc, code);
    }
    if let Some(rest) = code.strip_prefix("(void)") {
        let inner = rest
            .trim()
            .strip_suffix(';')
            .ok_or(BootFault::Lift { pc })?
            .trim();
        let _ = value(cpu, pc, inner)?;
        return Ok(());
    }
    if code.starts_with("if (") {
        return conditional(cpu, pc, code);
    }
    if let Some(rest) = code.strip_prefix("c->tpidrro = ") {
        let expr = rest.strip_suffix(';').ok_or(BootFault::Lift { pc })?;
        let value = value(cpu, pc, expr)?;
        unsafe { (*cpu).tpidrro = value };
        return Ok(());
    }
    if let Some(rest) = code.strip_prefix("c->tpidr = ") {
        let expr = rest.strip_suffix(';').ok_or(BootFault::Lift { pc })?;
        let value = value(cpu, pc, expr)?;
        unsafe { (*cpu).tpidr = value };
        return Ok(());
    }
    if let Some(rest) = code.strip_prefix("c->nzcv = ") {
        let expr = rest.strip_suffix(';').ok_or(BootFault::Lift { pc })?;
        let flags = value(cpu, pc, expr)?;
        unsafe { (*cpu).nzcv = flags };
        return Ok(());
    }
    if let Some(rest) = code.strip_prefix("c->sp = ") {
        let expr = rest.strip_suffix(';').ok_or(BootFault::Lift { pc })?;
        let sp = value(cpu, pc, expr)?;
        unsafe { (*cpu).sp = sp };
        return Ok(());
    }
    if let Some(rest) = code.strip_prefix("c->x[") {
        let (dst, rhs) = rest.split_once("] = ").ok_or(BootFault::Lift { pc })?;
        let dst: usize = dst.parse().map_err(|_| BootFault::Lift { pc })?;
        let expr = rhs.strip_suffix(';').ok_or(BootFault::Lift { pc })?;
        let bits32 = expr.starts_with("(uint32_t)");
        let got = value(cpu, pc, expr)?;
        unsafe { (*cpu).x[dst] = if bits32 { got & 0xffff_ffff } else { got } };
        return Ok(());
    }
    Err(BootFault::Lift { pc })
}

pub(crate) fn condition(cpu: *mut cpu::Cpu, pc: u64, cond: &str) -> Result<bool, BootFault> {
    let cond = cond.trim();
    if let Some(name) = cond.strip_prefix("COND_") {
        let name = name.strip_suffix("(c)").ok_or(BootFault::Lift { pc })?;
        let flag = unsafe { (*cpu).nzcv };
        return Ok(cond_name(name)
            .ok_or(BootFault::Lift { pc })?
            .eval_packed(flag));
    }
    if let Some((left, right)) = split_top(cond, "!=") {
        return Ok(value(cpu, pc, left)? != value(cpu, pc, right)?);
    }
    if let Some((left, right)) = split_top(cond, "==") {
        return Ok(value(cpu, pc, left)? == value(cpu, pc, right)?);
    }
    Err(BootFault::Lift { pc })
}

fn atomic_rmw(cpu: *mut cpu::Cpu, pc: u64, code: &str) -> Result<(), BootFault> {
    let width = atomic_width(code).ok_or(BootFault::Lift { pc })?;
    let addr = atomic_addr(cpu, code).ok_or(BootFault::Lift { pc })?;
    let old = read_width(addr, width)?;
    if !code.contains("__atomic_load_n") {
        let operand = atomic_operand(cpu, pc, code)?;
        let new = if code.contains("__atomic_exchange_n") {
            operand
        } else if code.contains("__atomic_fetch_add") {
            old.wrapping_add(operand)
        } else if code.contains("__atomic_fetch_and") {
            old & operand
        } else if code.contains("__atomic_fetch_xor") {
            old ^ operand
        } else if code.contains("__atomic_fetch_or") {
            old | operand
        } else {
            return Err(BootFault::Lift { pc });
        };
        write_width(addr, width, new)?;
    }
    if code.starts_with("c->sp =") {
        unsafe { (*cpu).sp = old };
    } else if !code.starts_with("(void)") {
        let dest = x_list(code)
            .first()
            .copied()
            .ok_or(BootFault::Lift { pc })?;
        unsafe { (*cpu).x[dest] = old };
    }
    Ok(())
}

fn atomic_width(code: &str) -> Option<u32> {
    [
        ("(uint8_t *)", 1),
        ("(uint16_t *)", 2),
        ("(uint32_t *)", 4),
        ("(uint64_t *)", 8),
    ]
    .into_iter()
    .find_map(|(mark, width)| code.contains(mark).then_some(width))
}

fn atomic_addr(cpu: *mut cpu::Cpu, code: &str) -> Option<u64> {
    let rest = code.split("(uintptr_t)(").nth(1)?;
    let expr = rest.split(')').next()?.trim();
    eval(cpu, expr)
}

fn atomic_operand(cpu: *mut cpu::Cpu, pc: u64, code: &str) -> Result<u64, BootFault> {
    let rest = code.split("), ").nth(1).ok_or(BootFault::Lift { pc })?;
    let expr = rest.split(',').next().ok_or(BootFault::Lift { pc })?;
    value(cpu, pc, expr)
}

fn conditional(cpu: *mut cpu::Cpu, pc: u64, code: &str) -> Result<(), BootFault> {
    let rest = code.strip_prefix("if (").ok_or(BootFault::Lift { pc })?;
    let (cond, rest) = split_cond(rest).ok_or(BootFault::Lift { pc })?;
    let (then_stmt, else_stmt) = rest.split_once(" else ").ok_or(BootFault::Lift { pc })?;
    let take = condition(cpu, pc, cond)?;
    apply(cpu, pc, if take { then_stmt } else { else_stmt })
}

/// Split `COND_NE(c)) statement` after the `if (` has been removed.
fn split_cond(rest: &str) -> Option<(&str, &str)> {
    let mut depth = 1i32;
    for (index, byte) in rest.bytes().enumerate() {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((rest[..index].trim(), rest[index + 1..].trim()));
                }
            }
            _ => {}
        }
    }
    None
}

fn compare_exchange(cpu: *mut cpu::Cpu, pc: u64, code: &str) -> Result<(), BootFault> {
    let regs = x_list(code);
    let (Some(&expected_reg), Some(&dest)) = (regs.first(), regs.last()) else {
        return Err(BootFault::Lift { pc });
    };
    let width = atomic_width(code).ok_or(BootFault::Lift { pc })?;
    let expected = unsafe { (*cpu).x[expected_reg] };
    let addr = atomic_addr(cpu, code).ok_or(BootFault::Lift { pc })?;
    let desired_text = code
        .split("&e, ")
        .nth(1)
        .and_then(|rest| rest.split(", 0").next())
        .ok_or(BootFault::Lift { pc })?;
    let desired = value(cpu, pc, desired_text)?;
    let seen = compare_exchange_width(addr, width, expected, desired)?;
    unsafe { (*cpu).x[dest] = seen };
    Ok(())
}

/// The diagnostic runner and kernel serialize read-modify-write on one map.
fn compare_exchange_width(
    addr: u64,
    width: u32,
    expected: u64,
    desired: u64,
) -> Result<u64, BootFault> {
    if !matches!(width, 1 | 2 | 4 | 8) {
        return Err(BootFault::Lift { pc: addr });
    }
    let mask = if width >= 8 {
        u64::MAX
    } else {
        (1u64 << (width * 8)) - 1
    };
    let expected = expected & mask;
    let desired = desired & mask;
    active::with_space(|space| {
        let mut bytes = [0; 8];
        space.read(GuestAddr::new(addr), &mut bytes[..width as usize])?;
        let seen = u64::from_le_bytes(bytes) & mask;
        if seen == expected {
            space.write(
                GuestAddr::new(addr),
                &desired.to_le_bytes()[..width as usize],
            )?;
        }
        Ok(seen)
    })
    .map_err(|detail| BootFault::Memory { detail })
}

pub(crate) fn x_list(code: &str) -> Vec<usize> {
    code.match_indices("c->x[")
        .filter_map(|(at, _)| {
            code[at + 5..]
                .split(']')
                .next()
                .and_then(|text| text.parse().ok())
        })
        .collect()
}

fn block(cpu: *mut cpu::Cpu, pc: u64, code: &str) -> Result<(), BootFault> {
    let after = code.split_once("ea = ").ok_or(BootFault::Lift { pc })?.1;
    let (ea_text, rest) = after.split_once(';').ok_or(BootFault::Lift { pc })?;
    let ea = value(cpu, pc, ea_text)?;
    if let Some(width) = pair_width(rest) {
        let a = sign_load(rest, read_width(ea, width)?, width);
        let b = sign_load(
            rest,
            read_width(ea.wrapping_add(u64::from(width)), width)?,
            width,
        );
        let (left, right) = pair_dests(rest).ok_or(BootFault::Lift { pc })?;
        unsafe {
            (*cpu).x[left] = a;
            (*cpu).x[right] = b;
        }
    } else if let Some(width) = load_width(rest) {
        let loaded = sign_load(rest, read_width(ea, width)?, width);
        let dst = load_dest(rest).ok_or(BootFault::Lift { pc })?;
        unsafe { (*cpu).x[dst] = loaded };
    } else {
        for store in stores(rest) {
            let (disp, width, expr) = store.ok_or(BootFault::Lift { pc })?;
            if width == 16 {
                let index: usize = expr
                    .split('[')
                    .nth(1)
                    .and_then(|text| text.split(']').next())
                    .and_then(|text| text.parse().ok())
                    .ok_or(BootFault::Lift { pc })?;
                let bytes = unsafe { (*cpu).v[index].to_le_bytes() };
                let at = ea.wrapping_add(disp);
                active::with_space(|space| space.write(GuestAddr::new(at), &bytes))
                    .map_err(|detail| BootFault::Memory { detail })?;
            } else {
                let data = value(cpu, pc, expr)?;
                write_width(ea.wrapping_add(disp), width, data)?;
            }
        }
    }
    for stmt in rest.split(';') {
        let stmt = stmt.trim().trim_end_matches('}').trim();
        if let Some(written) = writeback(stmt) {
            let index = written.map_err(|()| BootFault::Lift { pc })?;
            unsafe { (*cpu).x[index] = ea };
            continue;
        }
        if stmt.starts_with("c->x[")
            && stmt.contains('=')
            && !stmt.contains("(a)")
            && !stmt.contains("(b)")
            && !stmt.contains("(v)")
        {
            apply(cpu, pc, &format!("{stmt};"))?;
        }
    }
    if let Some(update) = rest.split("c->sp = ea").nth(1) {
        let extra = update
            .trim_start()
            .strip_prefix('+')
            .map(number_prefix)
            .unwrap_or(Some(0));
        unsafe { (*cpu).sp = ea.wrapping_add(extra.ok_or(BootFault::Lift { pc })?) };
    }
    Ok(())
}

fn writeback(stmt: &str) -> Option<Result<usize, ()>> {
    let rest = stmt.strip_prefix("c->x[")?;
    let (index, rhs) = rest.split_once("] = ")?;
    if rhs.trim() == "ea" {
        Some(index.parse().map_err(|_| ()))
    } else {
        None
    }
}

fn pair_dests(rest: &str) -> Option<(usize, usize)> {
    let left = x_index(rest.split("c->x[").nth(1)?)?;
    let right = x_index(rest.split("c->x[").nth(2)?)?;
    Some((left, right))
}

fn pair_width(rest: &str) -> Option<u32> {
    if !rest.contains(" a = ") || !rest.contains(" b = ") {
        return None;
    }
    if rest.contains("LD64") {
        Some(8)
    } else if rest.contains("LD32") {
        Some(4)
    } else {
        None
    }
}

fn load_dest(rest: &str) -> Option<usize> {
    rest.split(';').find_map(|stmt| {
        let stmt = stmt.trim();
        stmt.contains("(v)").then(|| x_index(stmt))?
    })
}

fn sign_load(rest: &str, raw: u64, width: u32) -> u64 {
    let signed = rest.contains("(int64_t)")
        || rest.contains("(int32_t)")
        || rest.contains("(int16_t)")
        || rest.contains("(int8_t)");
    if !signed {
        return raw;
    }
    match width {
        1 => raw as u8 as i8 as i64 as u64,
        2 => raw as u16 as i16 as i64 as u64,
        4 => raw as u32 as i32 as i64 as u64,
        _ => raw,
    }
}

fn load_width(rest: &str) -> Option<u32> {
    if rest.contains("LD64") {
        Some(8)
    } else if rest.contains("LD32") {
        Some(4)
    } else if rest.contains("LD16") {
        Some(2)
    } else if rest.contains("LD8") {
        Some(1)
    } else {
        None
    }
}

fn stores(rest: &str) -> impl Iterator<Item = Option<(u64, u32, &str)>> {
    rest.split("ST").skip(1).map(|piece| {
        let (width, rest) = if let Some(rest) = piece.strip_prefix("64(") {
            (8, rest)
        } else if let Some(rest) = piece.strip_prefix("32(") {
            (4, rest)
        } else if let Some(rest) = piece.strip_prefix("16(") {
            (2, rest)
        } else if let Some(rest) = piece.strip_prefix("8(") {
            (1, rest)
        } else if let Some(rest) = piece.strip_prefix("128(") {
            (16, rest)
        } else {
            return None;
        };
        let (ea, value) = rest.split_once(',')?;
        let disp = if ea.trim() == "ea" {
            0
        } else {
            number(ea.trim().trim_start_matches("ea + "))?
        };
        let value = value.split(");").next()?.trim();
        Some((disp, width, value))
    })
}

pub(crate) fn value(cpu: *mut cpu::Cpu, pc: u64, expr: &str) -> Result<u64, BootFault> {
    eval(cpu, expr.trim()).ok_or(BootFault::Lift { pc })
}

fn x_index(text: &str) -> Option<usize> {
    let digits = text.split("c->x[").nth(1).unwrap_or(text);
    let end = digits.find(|ch: char| !ch.is_ascii_digit())?;
    digits[..end].parse().ok()
}

fn number_prefix(text: &str) -> Option<u64> {
    let text = text.trim();
    let end = text
        .find(|ch: char| !(ch.is_ascii_hexdigit() || ch == 'x' || ch == 'u' || ch == 'l'))
        .unwrap_or(text.len());
    number(&text[..end])
}

pub(crate) fn number(text: &str) -> Option<u64> {
    let text = text.trim().trim_end_matches("ull").trim_end_matches('u');
    if let Some(hex) = text.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).ok()
    } else {
        text.parse().ok()
    }
}

pub(crate) fn read_width(addr: u64, width: u32) -> Result<u64, BootFault> {
    if !matches!(width, 1 | 2 | 4 | 8) {
        return Err(BootFault::Lift { pc: addr });
    }
    let mut buf = [0u8; 8];
    let len = width as usize;
    active::with_space(|space| space.read(GuestAddr::new(addr), &mut buf[..len]))
        .map_err(|detail| BootFault::Memory { detail })?;
    Ok(match width {
        1 => u64::from(buf[0]),
        2 => u64::from(u16::from_le_bytes(buf[..2].try_into().unwrap())),
        4 => u64::from(u32::from_le_bytes(buf[..4].try_into().unwrap())),
        _ => u64::from_le_bytes(buf),
    })
}

pub(crate) fn write_width(addr: u64, width: u32, value: u64) -> Result<(), BootFault> {
    if !matches!(width, 1 | 2 | 4 | 8) {
        return Err(BootFault::Lift { pc: addr });
    }
    let bytes = &value.to_le_bytes()[..width as usize];
    active::with_space(|space| space.write(GuestAddr::new(addr), bytes))
        .map_err(|detail| BootFault::Memory { detail })
}
