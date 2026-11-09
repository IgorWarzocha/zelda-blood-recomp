//! Evaluate one lifted C expression.

pub(crate) fn eval(cpu: *mut cpu::Cpu, expr: &str) -> Option<u64> {
    let expr = expr.trim();
    if let Some(high) = mul_high(cpu, expr) {
        return Some(high);
    }
    if let Some((flags, primary, tail)) = peel_casts(expr) {
        let mut value = eval(cpu, primary)?;
        if flags & 1 != 0 {
            value = value as u32 as i32 as i64 as u64;
        } else if flags & 2 != 0 {
            value &= 0xffff_ffff;
        }
        return apply_tail(cpu, value, tail);
    }
    if let Some(inner) = cast_body(expr, "uint64_t") {
        return eval(cpu, inner);
    }
    if let Some(inner) = cast_body(expr, "uint32_t") {
        return Some(eval(cpu, inner)? & 0xffff_ffff);
    }
    if let Some(inner) = expr.strip_prefix("(uint32_t)") {
        return Some(eval(cpu, inner.trim())? & 0xffff_ffff);
    }
    if let Some(inner) = expr.strip_prefix("(uint64_t)") {
        return eval(cpu, inner.trim());
    }
    if let Some(inner) = cast_body(expr, "int64_t") {
        return eval(cpu, inner);
    }
    if let Some(inner) = cast_body(expr, "int32_t") {
        let value = eval(cpu, inner)? as u32 as i32 as i64 as u64;
        return Some(value);
    }
    if let Some(inner) = expr.strip_prefix('~') {
        return Some(!eval(cpu, inner.trim())?);
    }
    if let Some(inner) = expr.strip_prefix('-') {
        if !inner.starts_with('>') {
            return Some(eval(cpu, inner.trim())?.wrapping_neg());
        }
    }
    if let Some(inner) = wrapped(expr) {
        return eval(cpu, inner);
    }
    if let Some(loaded) = crate::exclusive::load(cpu, expr) {
        return loaded;
    }
    if let Some(value) = div_call(cpu, expr) {
        return value;
    }
    if let Some(args) = call_span(expr, "ROR64") {
        let (value, amount) = split_top(args, ",")?;
        let value = eval(cpu, value.trim())?;
        let amount = eval(cpu, amount.trim())? & 63;
        return Some(value.rotate_right(amount as u32));
    }
    if let Some(args) = call_span(expr, "ROR32") {
        let (value, amount) = split_top(args, ",")?;
        let value = eval(cpu, value.trim())? as u32;
        let amount = eval(cpu, amount.trim())? & 31;
        return Some(u64::from(value.rotate_right(amount as u32)));
    }
    if let Some(value) = timer(expr) {
        return Some(value);
    }
    if let Some((name, args)) = call(expr) {
        return helper(cpu, name, args);
    }
    if let Some((cond, rest)) = split_top(expr, "?") {
        let (yes, no) = split_top(rest, ":")?;
        let take = flag_cond(cpu, cond.trim())?;
        return eval(cpu, if take { yes.trim() } else { no.trim() });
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
    crate::lifted_op::number(expr)
}

/// High 64 bits of a 64×64 product. The lifter writes this as an `__int128` multiply.
fn mul_high(cpu: *mut cpu::Cpu, expr: &str) -> Option<u64> {
    if !expr.contains("__int128") || !expr.contains(">> 64") {
        return None;
    }
    let signed = expr.contains("(int64_t)");
    let mut regs = [0u64; 2];
    let mut found = 0;
    let mut rest = expr;
    while found < 2 {
        let start = rest.find("c->x[")?;
        rest = &rest[start + 5..];
        let end = rest.find(']')?;
        let index: usize = rest[..end].parse().ok()?;
        regs[found] = unsafe { (*cpu).x[index] };
        found += 1;
        rest = &rest[end + 1..];
    }
    let high = if signed {
        ((regs[0] as i64 as i128).wrapping_mul(regs[1] as i64 as i128) >> 64) as u64
    } else {
        ((regs[0] as u128).wrapping_mul(regs[1] as u128) >> 64) as u64
    };
    Some(high)
}

fn timer(expr: &str) -> Option<u64> {
    match expr {
        "rt_ticks()" => Some(crate::ticks::now()),
        "rt_tick_hz()" => Some(crate::ticks::HZ),
        _ => None,
    }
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
        "clz64" => u64::from(left.leading_zeros()),
        "clz32" => u64::from((left as u32).leading_zeros()),
        _ => return None,
    })
}

fn div_call(cpu: *mut cpu::Cpu, expr: &str) -> Option<Option<u64>> {
    for (name, kind) in [("udiv64", 0u8), ("udiv32", 1), ("sdiv64", 2), ("sdiv32", 3)] {
        let Some(args) = call_span(expr, name) else {
            continue;
        };
        let (left, right) = split_top(args, ",")?;
        let left = eval(cpu, left.trim())?;
        let right = eval(cpu, right.trim())?;
        return Some(Some(match kind {
            0 => div_u(left, right),
            1 => u64::from(div_u(left & 0xffff_ffff, right & 0xffff_ffff) as u32),
            2 => div_s64(left, right),
            _ => u64::from(div_s32(left as u32, right as u32) as u32),
        }));
    }
    None
}

fn div_u(left: u64, right: u64) -> u64 {
    if right == 0 { 0 } else { left / right }
}

fn div_s64(left: u64, right: u64) -> u64 {
    let left = left as i64;
    let right = right as i64;
    if right == 0 {
        0
    } else if left == i64::MIN && right == -1 {
        left as u64
    } else {
        left.wrapping_div(right) as u64
    }
}

fn div_s32(left: u32, right: u32) -> i32 {
    let left = left as i32;
    let right = right as i32;
    if right == 0 {
        0
    } else if left == i32::MIN && right == -1 {
        left
    } else {
        left.wrapping_div(right)
    }
}

pub(crate) fn call_span<'a>(expr: &'a str, name: &str) -> Option<&'a str> {
    let rest = expr.strip_prefix(name)?.strip_prefix('(')?;
    let mut depth = 1i32;
    for (index, byte) in rest.bytes().enumerate() {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return rest[index + 1..]
                        .trim()
                        .is_empty()
                        .then_some(&rest[..index]);
                }
            }
            _ => {}
        }
    }
    None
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
    // Lowest precedence first, so `a + b * c` is `a + (b * c)`.
    rightmost(expr, &["|"])
        .or_else(|| rightmost(expr, &["^"]))
        .or_else(|| rightmost(expr, &["&"]))
        .or_else(|| rightmost(expr, &["+", "-"]))
        .or_else(|| rightmost(expr, &["<<", ">>"]))
        .or_else(|| rightmost(expr, &["*"]))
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

pub(crate) fn split_top<'a>(expr: &'a str, sep: &str) -> Option<(&'a str, &'a str)> {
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

fn peel_casts(expr: &str) -> Option<(u8, &str, &str)> {
    let mut rest = expr;
    let mut flags = 0u8;
    loop {
        let Some((name, next)) = ["(int32_t)", "(uint32_t)", "(int64_t)", "(uint64_t)"]
            .into_iter()
            .find_map(|name| rest.strip_prefix(name).map(|next| (name, next.trim())))
        else {
            break;
        };
        flags |= match name {
            "(int32_t)" => 1,
            "(uint32_t)" => 2,
            _ => 0,
        };
        rest = next;
    }
    if rest.len() == expr.len() {
        return None;
    }
    let (primary, tail) = take_primary(rest)?;
    Some((flags, primary, tail))
}

fn take_primary(expr: &str) -> Option<(&str, &str)> {
    let expr = expr.trim();
    if expr.starts_with('(') {
        let mut depth = 0i32;
        for (index, byte) in expr.bytes().enumerate() {
            match byte {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((&expr[..=index], expr[index + 1..].trim()));
                    }
                }
                _ => {}
            }
        }
        return None;
    }
    let bytes = expr.as_bytes();
    let mut end = 0;
    while end < bytes.len() {
        if bytes[end] == b'-' && bytes.get(end + 1) == Some(&b'>') {
            end += 2;
            continue;
        }
        if matches!(
            bytes[end],
            b' ' | b'+' | b'-' | b'<' | b'>' | b'&' | b'|' | b'^' | b'*'
        ) {
            break;
        }
        end += 1;
    }
    if end == 0 {
        return None;
    }
    Some((&expr[..end], expr[end..].trim()))
}

fn apply_tail(cpu: *mut cpu::Cpu, left: u64, tail: &str) -> Option<u64> {
    let tail = tail.trim();
    if tail.is_empty() {
        return Some(left);
    }
    for op in ["<<", ">>", "+", "-", "&", "|", "^", "*"] {
        if let Some(rhs) = tail.strip_prefix(op) {
            let right = eval(cpu, rhs.trim())?;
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
    }
    None
}

fn cast_body<'a>(expr: &'a str, name: &str) -> Option<&'a str> {
    let rest = expr
        .strip_prefix('(')?
        .strip_prefix(name)?
        .strip_prefix(")(")?;
    let mut depth = 1i32;
    for (index, byte) in rest.bytes().enumerate() {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return rest[index + 1..]
                        .trim()
                        .is_empty()
                        .then_some(&rest[..index]);
                }
            }
            _ => {}
        }
    }
    None
}

fn flag_cond(cpu: *mut cpu::Cpu, cond: &str) -> Option<bool> {
    let cond = wrapped(cond).unwrap_or(cond).trim();
    let name = cond.strip_prefix("COND_")?.trim_end_matches("(c)");
    let flag = unsafe { (*cpu).nzcv };
    Some(cond_name(name)?.eval_packed(flag))
}

pub(crate) fn cond_name(name: &str) -> Option<cpu::Cond> {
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
