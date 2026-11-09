//! Floating-point two-register miscellaneous, across-lanes, and pairwise.

use cpu::{Fop, Lop};

use crate::Unsupported;
use crate::bits::bits;
use crate::simd::emit::{fp_ty, lanes, same, vq, vr, vw};

pub(crate) fn misc2_fp(word: u32, scalar: bool) -> Result<String, Unsupported> {
    let q = bits(word, 30, 1);
    let u = bits(word, 29, 1);
    let a_bit = bits(word, 23, 1);
    let sz = bits(word, 22, 1);
    let opc = bits(word, 12, 5);
    let n = bits(word, 5, 5);
    let d = bits(word, 0, 5);
    let ty = fp_ty(sz)?;
    if opc == 0b10110 || opc == 0b10111 {
        if a_bit != 0 {
            return Err(Unsupported::new("fcvtn a"));
        }
        if opc == 0b10110 && u != 0 {
            if sz == 0 {
                return Err(Unsupported::new("fcvtxn size"));
            }
            if scalar {
                return Ok(format!("FP_SETS({d}, simd_d2s_odd(c, VSF64({n})));"));
            }
            return Ok(format!("sv_fcvtn(c, 1, {q}, 1, {d}, {n});"));
        }
        if scalar || u != 0 {
            return Err(Unsupported::new("fcvtn/l"));
        }
        if opc == 0b10110 {
            return Ok(format!("sv_fcvtn(c, {sz}, {q}, 0, {d}, {n});"));
        }
        return Ok(format!("sv_fcvtl(c, {sz}, {q}, {d}, {n});"));
    }
    if !scalar && sz != 0 && q == 0 {
        return Err(Unsupported::new("fp misc 2d Q"));
    }
    let x = vq(ty.vt, q, n);
    if (0b01100..=0b01111).contains(&opc) {
        if a_bit == 0 {
            return Err(Unsupported::new("fp16 misc"));
        }
        return fp16_misc(scalar, q, u, opc, d, n, &ty, &x);
    }
    if opc == 0b11111 {
        if a_bit == 0 {
            return Err(Unsupported::new("fp misc 11111"));
        }
        if u != 0 {
            if scalar {
                return Err(Unsupported::new("scalar fsqrt"));
            }
            return Ok(format!(
                "SV_FOP_{}(FOP_SQRT, {q}, {d}, {x}, {x}, ({}){{}});",
                ty.f.to_uppercase(),
                ty.vt
            ));
        }
        if !scalar {
            return Err(Unsupported::new("vector frecpx"));
        }
        return Ok(format!(
            "{}({d}, recpx_{}(c, {}({n})));",
            ty.set, ty.f, ty.sf
        ));
    }
    if opc == 0b11000 || opc == 0b11001 {
        if scalar {
            return Err(Unsupported::new("scalar frint"));
        }
        let rm = match (u, a_bit, opc & 1) {
            (0, 0, 0) => 0,
            (0, 0, 1) => 2,
            (0, 1, 0) => 1,
            (0, 1, 1) => 3,
            (1, 0, 0) => 4,
            (1, 0, 1) => 5,
            (1, 1, 1) => 6,
            _ => return Err(Unsupported::new("frint")),
        };
        return Ok(vw(ty.vt, q, d, &format!("vfrint_{}(c, {x}, {rm})", ty.f)));
    }
    if opc == 0b11010 || opc == 0b11011 || (opc == 0b11100 && a_bit == 0) {
        let rm = match (opc, a_bit) {
            (0b11010, 0) => 0,
            (0b11010, 1) => 1,
            (0b11011, 0) => 2,
            (0b11011, 1) => 3,
            _ => 4,
        };
        if scalar {
            return Ok(format!(
                "c->v[{d}] = ({})toint_{}(c, {}({n}), {rm}, 0, {}, {u});",
                super::emit::ut(2 + sz)?,
                ty.f,
                ty.sf,
                32 << sz
            ));
        }
        return Ok(vw(
            ty.vu,
            q,
            d,
            &format!("vtoint_{}(c, {x}, {rm}, 0, {u})", ty.f),
        ));
    }
    if opc == 0b11100 {
        if scalar || sz != 0 {
            return Err(Unsupported::new("urecpe"));
        }
        let op = if u != 0 { Lop::Ursqrte } else { Lop::Urecpe };
        return Ok(same(
            &super::emit::lane(op, false),
            2,
            lanes(q, 2),
            d,
            n,
            -1,
            0,
            -1,
        ));
    }
    if opc == 0b11101 {
        if a_bit == 0 {
            if scalar {
                return Ok(format!(
                    "{}({d}, fromint_{}(c, {}({n}), {}, {u}, 0));",
                    ty.set,
                    ty.f,
                    ty.su,
                    32 << sz
                ));
            }
            return Ok(vw(
                ty.vt,
                q,
                d,
                &format!("vfromint_{}(c, {}, 0, {u})", ty.f, vr(ty.vu, n)),
            ));
        }
        if scalar {
            let name = if u != 0 { "rsqrte" } else { "recpe" };
            return Ok(format!(
                "{}({d}, {name}_{}(c, {}({n})));",
                ty.set, ty.f, ty.sf
            ));
        }
        let name = if u != 0 { "rsqrte" } else { "recpe" };
        return Ok(vw(ty.vt, q, d, &format!("v{name}_{}(c, {x})", ty.f)));
    }
    Err(Unsupported::new("fp misc opcode"))
}

fn fp16_misc(
    scalar: bool,
    q: u32,
    u: u32,
    opc: u32,
    d: u32,
    n: u32,
    ty: &super::emit::FpTy,
    x: &str,
) -> Result<String, Unsupported> {
    if opc == 0b01111 {
        if scalar {
            return Err(Unsupported::new("scalar fabs"));
        }
        let mask = if ty.f == "s" {
            "0x80000000u"
        } else {
            "0x8000000000000000ull"
        };
        let src = vr(ty.vu, n);
        let expr = if u != 0 {
            format!("{src} ^ {mask}")
        } else {
            format!("{src} & ~{mask}")
        };
        return Ok(vw(ty.vu, q, d, &expr));
    }
    let cop = match (opc, u) {
        (0b01100, 0) => Some((2, 0)),
        (0b01100, 1) => Some((1, 0)),
        (0b01101, 0) => Some((0, 0)),
        (0b01101, 1) => Some((1, 1)),
        (0b01110, 0) => Some((2, 1)),
        _ => None,
    };
    let Some((op, swap)) = cop else {
        return Err(Unsupported::new("fcm zero"));
    };
    if scalar {
        let (left, right) = if swap == 0 {
            (
                format!("({}){{{sf}({n})}}", ty.vt, sf = ty.sf),
                format!("({}){{}}", ty.vt),
            )
        } else {
            (
                format!("({}){{}}", ty.vt),
                format!("({}){{{sf}({n})}}", ty.vt, sf = ty.sf),
            )
        };
        return Ok(format!(
            "c->v[{d}] = ({})vcmp_{}(c, {op}, {left}, {right})[0];",
            super::emit::ut(if ty.f == "s" { 2 } else { 3 })?,
            ty.f
        ));
    }
    let (left, right) = if swap == 0 {
        (x.to_string(), format!("({}){{}}", ty.vt))
    } else {
        (format!("({}){{}}", ty.vt), x.to_string())
    };
    Ok(vw(
        ty.vu,
        q,
        d,
        &format!("vcmp_{}(c, {op}, {left}, {right})", ty.f),
    ))
}

pub(crate) fn across(word: u32) -> Result<String, Unsupported> {
    let q = bits(word, 30, 1);
    let u = bits(word, 29, 1);
    let sz = bits(word, 22, 2);
    let opc = bits(word, 12, 5);
    let n = bits(word, 5, 5);
    let d = bits(word, 0, 5);
    if opc == 0b01100 || opc == 0b01111 {
        if u == 0 {
            return Err(Unsupported::new("fp16 across"));
        }
        if q == 0 || (sz & 1) != 0 {
            return Err(Unsupported::new("fp across size"));
        }
        let fop = match (opc, sz >> 1) {
            (0b01100, 0) => Fop::Maxnm,
            (0b01100, 1) => Fop::Minnm,
            (0b01111, 0) => Fop::Max,
            _ => Fop::Min,
        };
        return Ok(format!(
            "sv_fred_s(c, {}, {d}, {n});",
            super::emit::fop(fop)
        ));
    }
    let op = match opc {
        0b00011 => Some(1),
        0b01010 => Some(2),
        0b11010 => Some(3),
        0b11011 => Some(0),
        _ => None,
    };
    let Some(op) = op else {
        return Err(Unsupported::new("across"));
    };
    if (op == 0 && u != 0) || sz == 3 || (sz == 2 && q == 0) {
        return Err(Unsupported::new("across"));
    }
    Ok(format!("sl_across(c, {op}, {u}, {q}, {sz}, {d}, {n});"))
}

pub(crate) fn scalar_pairwise(word: u32) -> Result<String, Unsupported> {
    let u = bits(word, 29, 1);
    let sz = bits(word, 22, 2);
    let opc = bits(word, 12, 5);
    let n = bits(word, 5, 5);
    let d = bits(word, 0, 5);
    if u == 0 {
        if opc == 0b11011 && sz == 3 {
            return Ok(format!("c->v[{d}] = (uint64_t)(VS64({n}) + VHI64({n}));"));
        }
        return Err(Unsupported::new("scalar pairwise"));
    }
    let fop = match (opc, sz >> 1) {
        (0b01100, 0) => Fop::Maxnm,
        (0b01100, 1) => Fop::Minnm,
        (0b01101, 0) => Fop::Add,
        (0b01111, 0) => Fop::Max,
        (0b01111, 1) => Fop::Min,
        _ => return Err(Unsupported::new("scalar fp pairwise")),
    };
    let ty = fp_ty(sz & 1)?;
    let elem = super::emit::vr(ty.vt, n);
    Ok(format!(
        "{}({d}, pair_{}(c, {}, {elem}[0], {elem}[1]));",
        ty.set,
        ty.f,
        super::emit::fop(fop)
    ))
}
