//! Floating-point three-same, and three-register different.

use cpu::{Fop, Lop};

use crate::bits::bits;
use crate::simd::emit::{fp_ty, pair_idx, shuf, sl_gen, vq, vw};
use crate::Unsupported;

pub(crate) fn three_same_fp(word: u32, scalar: bool) -> Result<String, Unsupported> {
    let q = bits(word, 30, 1);
    let u = bits(word, 29, 1);
    let a_bit = bits(word, 23, 1);
    let sz = bits(word, 22, 1);
    let m = bits(word, 16, 5);
    let opc = bits(word, 11, 5);
    let n = bits(word, 5, 5);
    let d = bits(word, 0, 5);
    if !scalar && sz != 0 && q == 0 {
        return Err(Unsupported::new("fp 2d Q"));
    }
    let ty = fp_ty(sz)?;
    let key = (u, a_bit, opc);
    if let Some(cop) = fcmp(key) {
        if scalar {
            return Ok(format!(
                "c->v[{d}] = ({ut})vcmp_{f}(c, {cop}, ({vt}){{{sf}({n})}}, ({vt}){{{sf}({m})}})[0];",
                ut = super::emit::ut(2 + sz)?,
                f = ty.f,
                vt = ty.vt,
                sf = ty.sf,
            ));
        }
        return Ok(vw(
            ty.vu,
            q,
            d,
            &format!(
                "vcmp_{}(c, {cop}, {}, {})",
                ty.f,
                vq(ty.vt, q, n),
                vq(ty.vt, q, m)
            ),
        ));
    }
    if scalar {
        let fop = match key {
            (0, 0, 0b11011) => Fop::Mulx,
            (0, 0, 0b11111) => Fop::Recps,
            (0, 1, 0b11111) => Fop::Rsqrts,
            (1, 1, 0b11010) => Fop::Abd,
            _ => return Err(Unsupported::new("scalar fp 3same")),
        };
        let x = if matches!(fop, Fop::Recps | Fop::Rsqrts) {
            format!("neg_{}({}({n}))", ty.f, ty.sf)
        } else {
            format!("{}({n})", ty.sf)
        };
        return Ok(format!(
            "{}({d}, op_{}(c, {}, {x}, {}({m}), 0));",
            ty.set,
            ty.f,
            super::emit::fop(fop),
            ty.sf
        ));
    }
    let a = vq(ty.vt, q, n);
    let b = vq(ty.vt, q, m);
    if let Some(fop) = fpair(key) {
        let (ev, od) = pair_idx(q, 2 + sz);
        return Ok(format!(
            "SV_FOP_{}({}, {q}, {d}, {}, {}, ({}){{}});",
            ty.f.to_uppercase(),
            super::emit::fop(fop),
            shuf(&a, &b, &ev),
            shuf(&a, &b, &od),
            ty.vt
        ));
    }
    if u == 0 && opc == 0b11001 {
        let neg = if a_bit == 0 {
            a.clone()
        } else {
            format!("vneg_{}({a})", ty.f)
        };
        return Ok(format!(
            "SV_FOP_{}(FOP_MADD, {q}, {d}, {}, {neg}, {b});",
            ty.f.to_uppercase(),
            vq(ty.vt, q, d)
        ));
    }
    let Some(fop) = fop3(key) else {
        return Err(Unsupported::new("fp 3same opcode"));
    };
    let a = if matches!(fop, Fop::Recps | Fop::Rsqrts) {
        format!("vneg_{}({a})", ty.f)
    } else {
        a
    };
    Ok(format!(
        "SV_FOP_{}({}, {q}, {d}, {a}, {b}, ({}){{}});",
        ty.f.to_uppercase(),
        super::emit::fop(fop),
        ty.vt
    ))
}

pub(crate) fn three_diff(word: u32, scalar: bool) -> Result<String, Unsupported> {
    let q = bits(word, 30, 1);
    let u = bits(word, 29, 1);
    let sz = bits(word, 22, 2);
    let m = bits(word, 16, 5);
    let opc = bits(word, 12, 4);
    let n = bits(word, 5, 5);
    let d = bits(word, 0, 5);
    if scalar {
        if u != 0 || !matches!(opc, 9 | 11 | 13) || (sz != 1 && sz != 2) {
            return Err(Unsupported::new("scalar 3diff"));
        }
        let op = match opc {
            9 => Lop::Sqdmlal,
            11 => Lop::Sqdmlsl,
            _ => Lop::Sqdmull,
        };
        return Ok(sl_gen(
            &super::emit::lane(op, false),
            sz,
            1,
            d,
            sz + 1,
            0,
            0,
            n,
            sz,
            0,
            m as i32,
            sz,
            0,
            -1,
            0,
        ));
    }
    if opc == 14 {
        if u != 0 {
            return Err(Unsupported::new("pmull U"));
        }
        if sz == 3 {
            return Ok(format!("sl_pmull64(c, {q}, {d}, {n}, {m});"));
        }
        if sz != 0 {
            return Err(Unsupported::new("pmull size"));
        }
    }
    if sz == 3 || opc == 15 {
        return Err(Unsupported::new("3diff size"));
    }
    let ne = 8 >> sz;
    let off = q * ne;
    if opc == 4 || opc == 6 {
        let op = match ((opc == 6) as u32) * 2 + u {
            0 => Lop::Addhn,
            1 => Lop::Raddhn,
            2 => Lop::Subhn,
            _ => Lop::Rsubhn,
        };
        return Ok(sl_gen(
            &super::emit::lane(op, false),
            sz,
            ne,
            d,
            sz,
            off,
            q,
            n,
            sz + 1,
            0,
            m as i32,
            sz + 1,
            0,
            -1,
            0,
        ));
    }
    if opc == 1 || opc == 3 {
        let op = if opc == 1 { Lop::Addw } else { Lop::Subw };
        return Ok(sl_gen(
            &super::emit::lane(op, u != 0),
            sz,
            ne,
            d,
            sz + 1,
            0,
            0,
            n,
            sz + 1,
            0,
            m as i32,
            sz,
            off,
            -1,
            0,
        ));
    }
    let op = match opc {
        0 => Lop::Addl,
        2 => Lop::Subl,
        5 => Lop::Abal,
        7 => Lop::Abdl,
        8 => Lop::Mlal,
        10 => Lop::Mlsl,
        12 => Lop::Mull,
        9 => Lop::Sqdmlal,
        11 => Lop::Sqdmlsl,
        13 => Lop::Sqdmull,
        14 => Lop::Pmull,
        _ => return Err(Unsupported::new("3diff opcode")),
    };
    let saturating = matches!(op, Lop::Sqdmlal | Lop::Sqdmlsl | Lop::Sqdmull);
    if saturating && (u != 0 || (sz != 1 && sz != 2)) {
        return Err(Unsupported::new("sqdmull"));
    }
    let unsigned = u != 0 && !saturating && op != Lop::Pmull;
    Ok(sl_gen(
        &super::emit::lane(op, unsigned),
        sz,
        ne,
        d,
        sz + 1,
        0,
        0,
        n,
        sz,
        off,
        m as i32,
        sz,
        off,
        -1,
        0,
    ))
}

fn fcmp(key: (u32, u32, u32)) -> Option<u32> {
    match key {
        (0, 0, 0b11100) => Some(0),
        (1, 0, 0b11100) => Some(1),
        (1, 1, 0b11100) => Some(2),
        (1, 0, 0b11101) => Some(3),
        (1, 1, 0b11101) => Some(4),
        _ => None,
    }
}

fn fpair(key: (u32, u32, u32)) -> Option<Fop> {
    match key {
        (1, 0, 0b11000) => Some(Fop::Maxnm),
        (1, 1, 0b11000) => Some(Fop::Minnm),
        (1, 0, 0b11010) => Some(Fop::Add),
        (1, 0, 0b11110) => Some(Fop::Max),
        (1, 1, 0b11110) => Some(Fop::Min),
        _ => None,
    }
}

fn fop3(key: (u32, u32, u32)) -> Option<Fop> {
    match key {
        (0, 0, 0b11000) => Some(Fop::Maxnm),
        (0, 0, 0b11010) => Some(Fop::Add),
        (0, 0, 0b11011) => Some(Fop::Mulx),
        (0, 0, 0b11110) => Some(Fop::Max),
        (0, 0, 0b11111) => Some(Fop::Recps),
        (0, 1, 0b11000) => Some(Fop::Minnm),
        (0, 1, 0b11010) => Some(Fop::Sub),
        (0, 1, 0b11110) => Some(Fop::Min),
        (0, 1, 0b11111) => Some(Fop::Rsqrts),
        (1, 0, 0b11011) => Some(Fop::Mul),
        (1, 0, 0b11111) => Some(Fop::Div),
        (1, 1, 0b11010) => Some(Fop::Abd),
        _ => None,
    }
}
