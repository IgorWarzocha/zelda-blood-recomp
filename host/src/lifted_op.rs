//! Apply one lifted data-processing or memory statement.

use memory::GuestAddr;

use crate::active;
use crate::fault::BootFault;

pub(crate) fn apply(cpu: *mut cpu::Cpu, pc: u64, code: &str) -> Result<(), BootFault> {
    let code = code.trim();
    if code.contains("hint") || code.starts_with("rt_svc(") {
        if code.starts_with("rt_svc(") {
            unsafe { (*cpu).x[0] = 0 };
        }
        return Ok(());
    }
    if code.contains("__atomic_load_n") || code.contains("lda8(") {
        let index = x_index(code).ok_or(BootFault::Lift { pc })?;
        let addr = unsafe { (*cpu).x[index] };
        unsafe { (*cpu).x[8] = read_width(addr, 1)? };
        return Ok(());
    }
    if code.starts_with('{') {
        return block(cpu, pc, code);
    }
    if let Some(rest) = code.strip_prefix("(void)(") {
        let inner = rest.strip_suffix(");").ok_or(BootFault::Lift { pc })?;
        let _ = value(cpu, pc, inner)?;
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

fn block(cpu: *mut cpu::Cpu, pc: u64, code: &str) -> Result<(), BootFault> {
    let after = code.split_once("ea = ").ok_or(BootFault::Lift { pc })?.1;
    let (ea_text, rest) = after.split_once(';').ok_or(BootFault::Lift { pc })?;
    let ea = address(cpu, pc, ea_text)?;
    if rest.contains("uint64_t a = LD64") {
        let a = read_width(ea, 8)?;
        let b = read_width(ea.wrapping_add(8), 8)?;
        let (left, right) = pair_dests(rest).ok_or(BootFault::Lift { pc })?;
        unsafe {
            (*cpu).x[left] = a;
            (*cpu).x[right] = b;
        }
    } else if let Some(width) = load_width(rest) {
        let loaded = read_width(ea, width)?;
        let dst = x_index(rest).ok_or(BootFault::Lift { pc })?;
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
                active::with_space(|space| {
                    space.write(GuestAddr::new(ea.wrapping_add(disp)), &bytes)
                })
                .map_err(|_| BootFault::Lift { pc })?;
            } else {
                let data = value(cpu, pc, expr).map_err(|err| {
                    eprintln!("host: value {expr:?}");
                    err
                })?;
                write_width(ea.wrapping_add(disp), width, data).map_err(|err| {
                    eprintln!("host: write {width} at {:#x}", ea.wrapping_add(disp));
                    err
                })?;
            }
        }
    }
    for stmt in rest.split(';') {
        let stmt = stmt.trim();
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

fn pair_dests(rest: &str) -> Option<(usize, usize)> {
    let left = x_index(rest.split("c->x[").nth(1)?)?;
    let right = x_index(rest.split("c->x[").nth(2)?)?;
    Some((left, right))
}

fn load_width(rest: &str) -> Option<u32> {
    if rest.contains("LD64") {
        Some(8)
    } else if rest.contains("LD32") {
        Some(4)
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

fn address(cpu: *mut cpu::Cpu, pc: u64, text: &str) -> Result<u64, BootFault> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("c->sp") {
        let off = signed_tail(rest).ok_or(BootFault::Lift { pc })?;
        return Ok(unsafe { (*cpu).sp.wrapping_add(off as u64) });
    }
    if let Some(rest) = text.strip_prefix("c->x[") {
        let (index, tail) = rest.split_once(']').ok_or(BootFault::Lift { pc })?;
        let index: usize = index.parse().map_err(|_| BootFault::Lift { pc })?;
        let off = signed_tail(tail).ok_or(BootFault::Lift { pc })?;
        return Ok(unsafe { (*cpu).x[index].wrapping_add(off as u64) });
    }
    Err(BootFault::Lift { pc })
}

fn signed_tail(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.is_empty() {
        return Some(0);
    }
    if let Some(rest) = text.strip_prefix('+') {
        return i64::try_from(number(rest)?).ok();
    }
    if let Some(rest) = text.strip_prefix('-') {
        return Some(-i64::try_from(number(rest)?).ok()?);
    }
    None
}

fn value(cpu: *mut cpu::Cpu, pc: u64, expr: &str) -> Result<u64, BootFault> {
    eval(cpu, expr.trim()).ok_or(BootFault::Lift { pc })
}

fn eval(cpu: *mut cpu::Cpu, expr: &str) -> Option<u64> {
    let expr = expr.trim();
    if let Some(inner) = expr.strip_prefix("(uint64_t)(") {
        return eval(cpu, strip_paren(inner)?);
    }
    if let Some(inner) = expr.strip_prefix("(uint32_t)(") {
        return Some(eval(cpu, strip_paren(inner)?)? & 0xffff_ffff);
    }
    if let Some(inner) = expr.strip_prefix("(uint32_t)") {
        return Some(eval(cpu, inner.trim())? & 0xffff_ffff);
    }
    if let Some(inner) = expr.strip_prefix("(uint64_t)") {
        return eval(cpu, inner.trim());
    }
    if let Some(inner) = wrapped(expr) {
        return eval(cpu, inner);
    }
    if let Some((name, args)) = call(expr) {
        return helper(cpu, name, args);
    }
    if let Some((left, op, right)) = split_binop(expr) {
        let left = eval(cpu, left)?;
        let right = eval(cpu, right)?;
        return Some(match op {
            "+" => left.wrapping_add(right),
            "-" => left.wrapping_sub(right),
            "*" => left.wrapping_mul(right),
            "&" => left & right,
            "|" => left | right,
            "^" => left ^ right,
            "<<" => left.wrapping_shl(right as u32),
            ">>" => left.wrapping_shr(right as u32),
            _ => return None,
        });
    }
    if expr == "c->sp" {
        return Some(unsafe { (*cpu).sp });
    }
    if expr == "c->tpidrro" || expr == "c->tpidr" {
        return Some(unsafe {
            if expr.ends_with("tpidr") {
                (*cpu).tpidr
            } else {
                (*cpu).tpidrro
            }
        });
    }
    if let Some(index) = expr.strip_prefix("c->x[") {
        let index: usize = index.strip_suffix(']')?.parse().ok()?;
        return Some(unsafe { (*cpu).x[index] });
    }
    number(expr)
}

fn helper(cpu: *mut cpu::Cpu, name: &str, args: &str) -> Option<u64> {
    let (left_text, right_text) = split_top(args, ",").unwrap_or((args, "0"));
    let left = eval(cpu, left_text.trim())?;
    let right = eval(cpu, right_text.trim())?;
    // SAFETY: `cpu` is the live register file. These helpers update NZCV.
    let cpu = unsafe { &mut *cpu };
    Some(match name {
        "subs64" => cpu.subs64(left, right),
        "adds64" => cpu.adds64(left, right),
        "logic64" => cpu.logic64(left),
        "subs32" => u64::from(cpu.subs32(left as u32, right as u32)),
        "adds32" => u64::from(cpu.adds32(left as u32, right as u32)),
        "logic32" => u64::from(cpu.logic32(left as u32)),
        "adc64" => cpu.adc64(left, right),
        "adc32" => u64::from(cpu.adc32(left as u32, right as u32)),
        "adcs64" => cpu.adcs64(left, right),
        "adcs32" => u64::from(cpu.adcs32(left as u32, right as u32)),
        _ => return None,
    })
}

fn call(expr: &str) -> Option<(&str, &str)> {
    let (name, rest) = expr.split_once('(')?;
    if !name
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        return None;
    }
    let args = rest.strip_prefix("c,")?.trim();
    Some((name, args.strip_suffix(')')?))
}

fn split_binop(expr: &str) -> Option<(&str, &'static str, &str)> {
    rightmost(expr, &["|"])
        .or_else(|| rightmost(expr, &["^"]))
        .or_else(|| rightmost(expr, &["&"]))
        .or_else(|| rightmost(expr, &["*"]))
        .or_else(|| rightmost(expr, &["+", "-"]))
        .or_else(|| rightmost(expr, &["<<", ">>"]))
}

fn rightmost<'a>(expr: &'a str, ops: &[&'static str]) -> Option<(&'a str, &'static str, &'a str)> {
    let bytes = expr.as_bytes();
    let mut depth = 0i32;
    let mut at = bytes.len();
    while at > 0 {
        at -= 1;
        match bytes[at] {
            b')' => depth += 1,
            b'(' => depth -= 1,
            _ if depth != 0 => {}
            b'>' if at > 0 && bytes[at - 1] == b'-' => {}
            _ => {
                for op in ops {
                    let len = op.len();
                    if at >= len - 1
                        && expr.is_char_boundary(at + 1 - len)
                        && &expr[at + 1 - len..at + 1] == *op
                        && (*op != "-" || at + 1 >= bytes.len() || bytes[at + 1] != b'>')
                    {
                        let start = at + 1 - len;
                        if start == 0 {
                            continue;
                        }
                        return Some((expr[..start].trim(), op, expr[at + 1..].trim()));
                    }
                }
            }
        }
    }
    None
}

fn split_top<'a>(expr: &'a str, sep: &str) -> Option<(&'a str, &'a str)> {
    let bytes = expr.as_bytes();
    let mut depth = 0i32;
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ if depth == 0 && expr[index..].starts_with(sep) => {
                return Some((&expr[..index], &expr[index + sep.len()..]));
            }
            _ => {}
        }
        index += 1;
    }
    None
}

fn wrapped(expr: &str) -> Option<&str> {
    if !expr.starts_with('(') || !expr.ends_with(')') {
        return None;
    }
    let mut depth = 0i32;
    for (index, byte) in expr.bytes().enumerate() {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return (index + 1 == expr.len()).then_some(&expr[1..expr.len() - 1]);
                }
            }
            _ => {}
        }
    }
    None
}

fn strip_paren(text: &str) -> Option<&str> {
    let text = text.trim();
    text.strip_suffix(')')
}

fn cond_name(name: &str) -> Option<cpu::Cond> {
    Some(match name {
        "EQ" => cpu::Cond::Eq,
        "NE" => cpu::Cond::Ne,
        "CS" => cpu::Cond::Cs,
        "CC" => cpu::Cond::Cc,
        "MI" => cpu::Cond::Mi,
        "PL" => cpu::Cond::Pl,
        "VS" => cpu::Cond::Vs,
        "VC" => cpu::Cond::Vc,
        "HI" => cpu::Cond::Hi,
        "LS" => cpu::Cond::Ls,
        "GE" => cpu::Cond::Ge,
        "LT" => cpu::Cond::Lt,
        "GT" => cpu::Cond::Gt,
        "LE" => cpu::Cond::Le,
        _ => return None,
    })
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

fn number(text: &str) -> Option<u64> {
    let text = text.trim().trim_end_matches("ull").trim_end_matches('u');
    if let Some(hex) = text.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).ok()
    } else {
        text.parse().ok()
    }
}

fn read_width(addr: u64, width: u32) -> Result<u64, BootFault> {
    let mut buf = [0u8; 8];
    let len = width as usize;
    active::with_space(|space| space.read(GuestAddr::new(addr), &mut buf[..len]))
        .map_err(|_| BootFault::Lift { pc: addr })?;
    Ok(match width {
        1 => u64::from(buf[0]),
        4 => u64::from(u32::from_le_bytes(buf[..4].try_into().unwrap())),
        _ => u64::from_le_bytes(buf),
    })
}

fn write_width(addr: u64, width: u32, value: u64) -> Result<(), BootFault> {
    let bytes = value.to_le_bytes();
    active::with_space(|space| space.write(GuestAddr::new(addr), &bytes[..width as usize]))
        .map_err(|_| BootFault::Lift { pc: addr })
}
