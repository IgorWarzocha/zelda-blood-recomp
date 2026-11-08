//! Exclusive loads and stores, CAS, and LSE atomics.

use crate::bits::bits;
use crate::gpr::{set_reg, w, x, xs};
use crate::{Insn, Unsupported};

pub(crate) fn exclusive(word: u32) -> Result<Insn, Unsupported> {
    let size = bits(word, 30, 2);
    let o2 = bits(word, 23, 1);
    let l = bits(word, 22, 1);
    let o1 = bits(word, 21, 1);
    let rs = bits(word, 16, 5);
    let rn = bits(word, 5, 5);
    let rt = bits(word, 0, 5);
    let nbits = 8 << size;
    let addr = xs(rn);
    if o1 != 0 {
        if o2 != 0 {
            return cas(size, rs, rt, &addr);
        }
        if bits(word, 31, 1) != 0 {
            return excl_pair(bits(word, 30, 1), l, rs, bits(word, 10, 5), rt, &addr);
        }
        return casp(bits(word, 30, 1), rs, rt, &addr);
    }
    if o2 == 0 {
        if l != 0 {
            return Ok(Insn::op(set_reg(
                1,
                rt,
                &format!("ldx{nbits}(c, {addr})"),
                false,
            )));
        }
        let store = set_reg(0, rs, "st", false);
        return Ok(Insn::op(format!(
            "{{ uint32_t st = stx{nbits}(c, {addr}, {}); {store} }}",
            x(rt)
        )));
    }
    if l != 0 {
        return Ok(Insn::op(set_reg(
            1,
            rt,
            &format!("lda{nbits}({addr})"),
            false,
        )));
    }
    Ok(Insn::op(format!("stl{nbits}({addr}, {});", x(rt))))
}

pub(crate) fn excl_pair(
    sz: u32,
    l: u32,
    rs: u32,
    rt2: u32,
    rt: u32,
    addr: &str,
) -> Result<Insn, Unsupported> {
    if l != 0 {
        if sz != 0 {
            let lo = set_reg(1, rt, "(uint64_t)p", false);
            let hi = set_reg(1, rt2, "(uint64_t)(p >> 64)", false);
            return Ok(Insn::op(format!(
                "{{ __uint128_t p = ldxp128(c, {addr}); {lo} {hi} }}"
            )));
        }
        let lo = set_reg(0, rt, "p", false);
        let hi = set_reg(0, rt2, "p >> 32", false);
        return Ok(Insn::op(format!(
            "{{ uint64_t p = ldx64(c, {addr}); {lo} {hi} }}"
        )));
    }
    let st = if sz != 0 {
        format!("stxp128(c, {addr}, {}, {})", x(rt), x(rt2))
    } else {
        format!(
            "stx64(c, {addr}, (uint64_t){} | ((uint64_t){} << 32))",
            w(rt),
            w(rt2)
        )
    };
    let status = set_reg(0, rs, "st", false);
    Ok(Insn::op(format!("{{ uint32_t st = {st}; {status} }}")))
}

pub(crate) fn cas(size: u32, rs: u32, rt: u32, addr: &str) -> Result<Insn, Unsupported> {
    let ty = format!("uint{}_t", 8 << size);
    let stored = set_reg(u32::from(size == 3), rs, "e", false);
    Ok(Insn::op(format!(
        "{{ {ty} e = ({ty}){}; __atomic_compare_exchange_n(({ty} *)(uintptr_t)({addr}), &e, ({ty}){}, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST); {stored} }}",
        x(rs),
        x(rt)
    )))
}

pub(crate) fn casp(sz: u32, rs: u32, rt: u32, addr: &str) -> Result<Insn, Unsupported> {
    if (rs & 1) != 0 || (rt & 1) != 0 {
        return Err(Unsupported::new("casp odd register"));
    }
    let (ty, expected, stored, lo, hi) = if sz != 0 {
        (
            "__uint128_t",
            format!(
                "(({ty}){} << 64) | {}",
                x(rs + 1),
                x(rs),
                ty = "__uint128_t"
            ),
            format!(
                "(({ty}){} << 64) | {}",
                x(rt + 1),
                x(rt),
                ty = "__uint128_t"
            ),
            set_reg(1, rs, "(uint64_t)e", false),
            set_reg(1, rs + 1, "(uint64_t)(e >> 64)", false),
        )
    } else {
        (
            "uint64_t",
            format!("(uint64_t){} | ((uint64_t){} << 32)", w(rs), w(rs + 1)),
            format!("(uint64_t){} | ((uint64_t){} << 32)", w(rt), w(rt + 1)),
            set_reg(0, rs, "e", false),
            set_reg(0, rs + 1, "e >> 32", false),
        )
    };
    Ok(Insn::op(format!(
        "{{ {ty} e = {expected}; __atomic_compare_exchange_n(({ty} *)(uintptr_t)({addr}), &e, {stored}, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST); {lo} {hi} }}"
    )))
}

pub(crate) fn atomic(word: u32) -> Result<Insn, Unsupported> {
    let size = bits(word, 30, 2);
    let a = bits(word, 23, 1);
    let r = bits(word, 22, 1);
    let rs = bits(word, 16, 5);
    let o3 = bits(word, 15, 1);
    let opc = bits(word, 12, 3);
    let rn = bits(word, 5, 5);
    let rt = bits(word, 0, 5);
    let nbits = 8 << size;
    let ty = format!("uint{nbits}_t");
    let ptr = format!("({ty} *)(uintptr_t)({})", xs(rn));
    let value = format!("({ty}){}", x(rs));
    let order = [
        "__ATOMIC_RELAXED",
        "__ATOMIC_RELEASE",
        "__ATOMIC_ACQUIRE",
        "__ATOMIC_ACQ_REL",
    ][((a << 1) | r) as usize];
    let expr = if o3 != 0 {
        if opc == 4 && a != 0 && r == 0 && rs == 31 {
            format!("__atomic_load_n({ptr}, __ATOMIC_ACQUIRE)")
        } else if opc != 0 {
            return Err(Unsupported::new("ldapr"));
        } else {
            format!("__atomic_exchange_n({ptr}, {value}, {order})")
        }
    } else if opc < 4 {
        let (name, operand) = match opc {
            0 => ("add", value.clone()),
            1 => ("and", format!("({ty})~{}", x(rs))),
            2 => ("xor", value.clone()),
            _ => ("or", value.clone()),
        };
        format!("__atomic_fetch_{name}({ptr}, {operand}, {order})")
    } else {
        let name = ["smax", "smin", "umax", "umin"][(opc - 4) as usize];
        format!("atomic_{name}{nbits}({}, {value})", xs(rn))
    };
    Ok(Insn::op(set_reg(u32::from(size == 3), rt, &expr, false)))
}
