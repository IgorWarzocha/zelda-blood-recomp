//! C expressions for general-purpose registers.
//!
//! `c->x[n]` and `c->sp` are the names `recomp/regs.py` rewrites into locals.
//! x31 is the zero register unless the encoding writes or reads SP.

const COND: [&str; 14] = [
    "EQ", "NE", "CS", "CC", "MI", "PL", "VS", "VC", "HI", "LS", "GE", "LT", "GT", "LE",
];

pub(crate) fn x(reg: u32) -> String {
    if reg == 31 {
        "0ull".to_string()
    } else {
        format!("c->x[{reg}]")
    }
}

pub(crate) fn xs(reg: u32) -> String {
    if reg == 31 {
        "c->sp".to_string()
    } else {
        format!("c->x[{reg}]")
    }
}

pub(crate) fn w(reg: u32) -> String {
    if reg == 31 {
        "0u".to_string()
    } else {
        format!("(uint32_t)c->x[{reg}]")
    }
}

pub(crate) fn ws(reg: u32) -> String {
    if reg == 31 {
        "(uint32_t)c->sp".to_string()
    } else {
        format!("(uint32_t)c->x[{reg}]")
    }
}

pub(crate) fn r(sf: u32, reg: u32, sp: bool) -> String {
    if sf != 0 {
        if sp {
            xs(reg)
        } else {
            x(reg)
        }
    } else if sp {
        ws(reg)
    } else {
        w(reg)
    }
}

/// Statement writing `expr` to Rd. A 32-bit result is zero-extended.
pub(crate) fn set_reg(sf: u32, reg: u32, expr: &str, sp: bool) -> String {
    if reg == 31 && !sp {
        return format!("(void)({expr});");
    }
    let dst = if reg == 31 { "c->sp" } else { "c->x" };
    if reg == 31 {
        if sf != 0 {
            format!("{dst} = (uint64_t)({expr});")
        } else {
            format!("{dst} = (uint32_t)({expr});")
        }
    } else if sf != 0 {
        format!("c->x[{reg}] = (uint64_t)({expr});")
    } else {
        format!("c->x[{reg}] = (uint32_t)({expr});")
    }
}

pub(crate) fn shift_expr(sf: u32, value: &str, kind: u32, amount: u32) -> String {
    if amount == 0 && kind != 3 {
        return value.to_string();
    }
    match kind {
        0 => format!("({value} << {amount})"),
        1 => format!("({value} >> {amount})"),
        2 if sf != 0 => format!("(uint64_t)((int64_t){value} >> {amount})"),
        2 => format!("(uint32_t)((int32_t){value} >> {amount})"),
        _ => {
            let width = if sf != 0 { 64 } else { 32 };
            format!("ROR{width}({value}, {amount})")
        }
    }
}

pub(crate) fn extend_expr(reg: u32, option: u32, shift: u32) -> String {
    let base = x(reg);
    let extended = match option {
        0 => format!("(uint64_t)(uint8_t){base}"),
        1 => format!("(uint64_t)(uint16_t){base}"),
        2 => format!("(uint64_t)(uint32_t){base}"),
        3 | 7 => base,
        4 => format!("(uint64_t)(int64_t)(int8_t){base}"),
        5 => format!("(uint64_t)(int64_t)(int16_t){base}"),
        _ => format!("(uint64_t)(int64_t)(int32_t){base}"),
    };
    if shift == 0 {
        extended
    } else {
        format!("({extended} << {shift})")
    }
}

pub(crate) fn cond_expr(cond: u32) -> String {
    if (cond as usize) < COND.len() {
        format!("COND_{}(c)", COND[cond as usize])
    } else {
        "1".to_string()
    }
}

const _: () = {
    assert!(cpu::Cond::Eq as i32 == 0);
    assert!(cpu::Cond::Le as i32 == 13);
    assert!(COND.len() == 14);
};
