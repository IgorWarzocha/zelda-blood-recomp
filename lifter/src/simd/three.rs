//! AdvSIMD three-register same, integer and scalar.

use cpu::Lop;

use crate::bits::bits;
use crate::simd::emit::{lanes, pair_idx, same, shuf, vr, vs, vu, vw};
use crate::Unsupported;

pub(crate) fn three_same(word: u32, scalar: bool) -> Result<String, Unsupported> {
    let q = bits(word, 30, 1);
    let u = bits(word, 29, 1);
    let sz = bits(word, 22, 2);
    let m = bits(word, 16, 5);
    let opc = bits(word, 11, 5);
    let n = bits(word, 5, 5);
    let d = bits(word, 0, 5);
    if opc >= 0b11000 {
        return super::three_fp::three_same_fp(word, scalar);
    }
    if scalar {
        return three_same_scalar(u, sz, opc, d, n, m);
    }
    if sz == 3 && q == 0 && opc != 3 {
        return Err(Unsupported::new("3same 1d"));
    }
    let ne = lanes(q, sz);
    let ty = vu(sz)?;
    let sy = vs(sz)?;
    let a = vr(ty, n);
    let b = vr(ty, m);
    let o = vr(ty, d);
    let sa = vr(sy, n);
    let sb = vr(sy, m);
    let (x, y) = if u != 0 { (&a, &b) } else { (&sa, &sb) };
    if matches!(opc, 0 | 2 | 4 | 12 | 13 | 14 | 15) && sz == 3 {
        return Err(Unsupported::new("3same size"));
    }
    if opc == 0 {
        return Ok(same(
            &super::emit::lane(Lop::Hadd, u != 0),
            sz,
            ne,
            d,
            n,
            m as i32,
            0,
            -1,
        ));
    }
    if opc == 1 {
        let name = "add";
        return Ok(vw(
            ty,
            q,
            d,
            &format!("({ty})__builtin_elementwise_{name}_sat({x}, {y})"),
        ));
    }
    if opc == 2 {
        return Ok(same(
            &super::emit::lane(Lop::Rhadd, u != 0),
            sz,
            ne,
            d,
            n,
            m as i32,
            0,
            -1,
        ));
    }
    if opc == 3 {
        let a64 = vr("vu64", n);
        let b64 = vr("vu64", m);
        let o64 = vr("vu64", d);
        let expr = match (u, sz) {
            (0, 0) => format!("{a64} & {b64}"),
            (0, 1) => format!("{a64} & ~{b64}"),
            (0, 2) => format!("{a64} | {b64}"),
            (0, _) => format!("{a64} | ~{b64}"),
            (_, 0) => format!("{a64} ^ {b64}"),
            (_, 1) => format!("({o64} & {a64}) | (~{o64} & {b64})"),
            (_, 2) => format!("({o64} & ~{b64}) | ({a64} & {b64})"),
            _ => format!("({o64} & {b64}) | ({a64} & ~{b64})"),
        };
        return Ok(vw("vu64", q, d, &expr));
    }
    if opc == 4 {
        return Ok(same(
            &super::emit::lane(Lop::Hsub, u != 0),
            sz,
            ne,
            d,
            n,
            m as i32,
            0,
            -1,
        ));
    }
    if opc == 5 {
        return Ok(vw(
            ty,
            q,
            d,
            &format!("({ty})__builtin_elementwise_sub_sat({x}, {y})"),
        ));
    }
    if opc == 6 {
        return Ok(vw(ty, q, d, &format!("({ty})({x} > {y})")));
    }
    if opc == 7 {
        return Ok(vw(ty, q, d, &format!("({ty})({x} >= {y})")));
    }
    if (8..=11).contains(&opc) {
        let op = [Lop::Shl, Lop::Qshl, Lop::Rshl, Lop::Qrshl][(opc - 8) as usize];
        return Ok(same(
            &super::emit::lane(op, u != 0),
            sz,
            ne,
            d,
            n,
            m as i32,
            0,
            -1,
        ));
    }
    if opc == 12 {
        return Ok(vw(
            ty,
            q,
            d,
            &format!("({ty})__builtin_elementwise_max({x}, {y})"),
        ));
    }
    if opc == 13 {
        return Ok(vw(
            ty,
            q,
            d,
            &format!("({ty})__builtin_elementwise_min({x}, {y})"),
        ));
    }
    if opc == 14 || opc == 15 {
        let diff = format!(
            "({ty})__builtin_elementwise_max({x}, {y}) - ({ty})__builtin_elementwise_min({x}, {y})"
        );
        let expr = if opc == 15 {
            format!("{o} + ({diff})")
        } else {
            diff
        };
        return Ok(vw(ty, q, d, &expr));
    }
    if opc == 16 {
        return Ok(vw(
            ty,
            q,
            d,
            &format!("{a} {} {b}", if u == 0 { "+" } else { "-" }),
        ));
    }
    if opc == 17 {
        let expr = if u != 0 {
            format!("({ty})({a} == {b})")
        } else {
            format!("({ty})(({a} & {b}) != 0)")
        };
        return Ok(vw(ty, q, d, &expr));
    }
    if sz == 3 && opc != 23 {
        return Err(Unsupported::new("3same size"));
    }
    if opc == 18 {
        return Ok(vw(
            ty,
            q,
            d,
            &format!("{o} {} {a} * {b}", if u == 0 { "+" } else { "-" }),
        ));
    }
    if opc == 19 {
        if u != 0 {
            if sz != 0 {
                return Err(Unsupported::new("pmul size"));
            }
            return Ok(same(
                &super::emit::lane(Lop::Pmul, false),
                0,
                ne,
                d,
                n,
                m as i32,
                0,
                -1,
            ));
        }
        return Ok(vw(ty, q, d, &format!("{a} * {b}")));
    }
    if matches!(opc, 20 | 21 | 23) {
        if opc == 23 && u != 0 {
            return Err(Unsupported::new("addp U"));
        }
        let (ev, od) = pair_idx(q, sz);
        let (left_src, right_src) = if u != 0 || opc == 23 {
            (&a, &b)
        } else {
            (&sa, &sb)
        };
        let left = shuf(left_src, right_src, &ev);
        let right = shuf(left_src, right_src, &od);
        if opc == 23 {
            return Ok(vw(ty, q, d, &format!("({ty})({left} + {right})")));
        }
        let name = if opc == 20 { "max" } else { "min" };
        return Ok(vw(
            ty,
            q,
            d,
            &format!("({ty})__builtin_elementwise_{name}({left}, {right})"),
        ));
    }
    if opc == 22 {
        if sz != 1 && sz != 2 {
            return Err(Unsupported::new("sqdmulh size"));
        }
        let op = if u != 0 { Lop::Sqrdmulh } else { Lop::Sqdmulh };
        return Ok(same(
            &super::emit::lane(op, false),
            sz,
            ne,
            d,
            n,
            m as i32,
            0,
            -1,
        ));
    }
    Err(Unsupported::new("3same opcode"))
}

fn three_same_scalar(
    u: u32,
    sz: u32,
    opc: u32,
    d: u32,
    n: u32,
    m: u32,
) -> Result<String, Unsupported> {
    if opc == 1 || opc == 5 {
        let op = if opc == 1 {
            if u != 0 {
                Lop::Uqadd
            } else {
                Lop::Sqadd
            }
        } else if u != 0 {
            Lop::Uqsub
        } else {
            Lop::Sqsub
        };
        return Ok(same(
            &super::emit::lane(op, false),
            sz,
            1,
            d,
            n,
            m as i32,
            0,
            -1,
        ));
    }
    if opc == 9 || opc == 11 {
        let op = if opc == 9 { Lop::Qshl } else { Lop::Qrshl };
        return Ok(same(
            &super::emit::lane(op, u != 0),
            sz,
            1,
            d,
            n,
            m as i32,
            0,
            -1,
        ));
    }
    if opc == 22 {
        if sz != 1 && sz != 2 {
            return Err(Unsupported::new("sqdmulh size"));
        }
        let op = if u != 0 { Lop::Sqrdmulh } else { Lop::Sqdmulh };
        return Ok(same(
            &super::emit::lane(op, false),
            sz,
            1,
            d,
            n,
            m as i32,
            0,
            -1,
        ));
    }
    if sz != 3 {
        return Err(Unsupported::new("scalar 3same size"));
    }
    let a = format!("VS64({n})");
    let b = format!("VS64({m})");
    let sa = format!("(int64_t)VS64({n})");
    let sb = format!("(int64_t)VS64({m})");
    let (x, y) = if u != 0 { (&a, &b) } else { (&sa, &sb) };
    let code = if opc == 6 {
        format!("c->v[{d}] = ({x} > {y}) ? ~0ull : 0;")
    } else if opc == 7 {
        format!("c->v[{d}] = ({x} >= {y}) ? ~0ull : 0;")
    } else if opc == 8 || opc == 10 {
        let op = if opc == 8 { Lop::Shl } else { Lop::Rshl };
        return Ok(same(
            &super::emit::lane(op, u != 0),
            3,
            1,
            d,
            n,
            m as i32,
            0,
            -1,
        ));
    } else if opc == 16 {
        format!(
            "c->v[{d}] = (uint64_t)({a} {} {b});",
            if u == 0 { "+" } else { "-" }
        )
    } else if opc == 17 {
        if u != 0 {
            format!("c->v[{d}] = ({a} == {b}) ? ~0ull : 0;")
        } else {
            format!("c->v[{d}] = ({a} & {b}) ? ~0ull : 0;")
        }
    } else {
        return Err(Unsupported::new("scalar 3same opcode"));
    };
    Ok(code)
}
