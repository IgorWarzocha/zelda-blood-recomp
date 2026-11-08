//! Scalar floating-point data processing.

use crate::bits::{bits, hx};
use crate::gpr::{set_reg, w, x};
use crate::simd::emit::fp_ty;
use crate::simd::imm::vfp_expand_imm;
use crate::Unsupported;

pub(crate) fn dp3(word: u32) -> Result<String, Unsupported> {
    let t = ftype(word)?;
    let o1 = bits(word, 21, 1);
    let o0 = bits(word, 15, 1);
    let ty = fp_ty(t)?;
    Ok(format!(
        "fp_fma_{}(c, {o1}, {}, {}, {}, {}, {});",
        ty.f,
        o1 ^ o0,
        bits(word, 0, 5),
        bits(word, 5, 5),
        bits(word, 16, 5),
        bits(word, 10, 5)
    ))
}

pub(crate) fn dp2(word: u32) -> Result<String, Unsupported> {
    let t = ftype(word)?;
    let opc = bits(word, 12, 4);
    let fop = match opc {
        0 => "FOP_MUL",
        1 => "FOP_DIV",
        2 => "FOP_ADD",
        3 => "FOP_SUB",
        4 => "FOP_MAX",
        5 => "FOP_MIN",
        6 => "FOP_MAXNM",
        7 => "FOP_MINNM",
        8 => "FOP_NMUL",
        _ => return Err(Unsupported::new("fp dp2")),
    };
    Ok(format!(
        "fp_op_{}(c, {fop}, {}, {}, {});",
        fp_ty(t)?.f,
        bits(word, 0, 5),
        bits(word, 5, 5),
        bits(word, 16, 5)
    ))
}

pub(crate) fn dp1(word: u32) -> Result<String, Unsupported> {
    let t = bits(word, 22, 2);
    let opc = bits(word, 15, 6);
    let d = bits(word, 0, 5);
    let n = bits(word, 5, 5);
    if t == 3 {
        return match opc {
            4 => Ok(format!("FP_SETS({d}, simd_h2s(c, VS16({n})));")),
            5 => Ok(format!("FP_SETD({d}, simd_h2d(c, VS16({n})));")),
            _ => Err(Unsupported::new("fp16 dp1")),
        };
    }
    if t == 2 {
        return Err(Unsupported::new("fp type"));
    }
    let ty = fp_ty(t)?;
    let sign = if t == 0 {
        "0x80000000u"
    } else {
        "0x8000000000000000ull"
    };
    if opc == 0 {
        return Ok(format!("c->v[{d}] = {}({n});", ty.su));
    }
    if opc == 1 {
        return Ok(format!("c->v[{d}] = {}({n}) & ~{sign};", ty.su));
    }
    if opc == 2 {
        return Ok(format!("c->v[{d}] = {}({n}) ^ {sign};", ty.su));
    }
    if opc == 3 {
        return Ok(format!("fp_op_{}(c, FOP_SQRT, {d}, {n}, {n});", ty.f));
    }
    if matches!(opc, 4 | 5 | 7) {
        let to = match opc {
            4 => 0,
            5 => 1,
            _ => 3,
        };
        if to == t {
            return Err(Unsupported::new("fcvt same"));
        }
        if to == 3 {
            let name = if t == 0 { "simd_s2h" } else { "simd_dd2h" };
            return Ok(format!("c->v[{d}] = {name}(c, {}({n}));", ty.sf));
        }
        return Ok(if to == 0 {
            format!("FP_SETS({d}, simd_d2s(c, VSF64({n})));")
        } else {
            format!("FP_SETD({d}, simd_s2d(c, VSF32({n})));")
        });
    }
    let rm = match opc {
        8 => 0,
        9 => 1,
        10 => 2,
        11 => 3,
        12 => 4,
        14 => 5,
        15 => 6,
        _ => return Err(Unsupported::new("fp dp1 opcode")),
    };
    Ok(format!(
        "{}({d}, frint_{}(c, {}({n}), {rm}));",
        ty.set, ty.f, ty.sf
    ))
}

pub(crate) fn cmp(word: u32) -> Result<String, Unsupported> {
    let t = ftype(word)?;
    if bits(word, 14, 2) != 0 || bits(word, 0, 3) != 0 {
        return Err(Unsupported::new("fcmp op"));
    }
    let ty = fp_ty(t)?;
    let n = bits(word, 5, 5);
    let b = if bits(word, 3, 1) != 0 {
        "0".to_string()
    } else {
        format!("{}({})", ty.sf, bits(word, 16, 5))
    };
    Ok(format!("c->nzcv = cmp_{}(c, {}({n}), {b});", ty.f, ty.sf))
}

pub(crate) fn ccmp(word: u32) -> Result<String, Unsupported> {
    let ty = fp_ty(ftype(word)?)?;
    Ok(format!(
        "c->nzcv = {} ? cmp_{}(c, {}({}), {}({})) : {};",
        crate::gpr::cond_expr(bits(word, 12, 4)),
        ty.f,
        ty.sf,
        bits(word, 5, 5),
        ty.sf,
        bits(word, 16, 5),
        hx((bits(word, 0, 4) as u64) << 28)
    ))
}

pub(crate) fn csel(word: u32) -> Result<String, Unsupported> {
    let ty = fp_ty(ftype(word)?)?;
    Ok(format!(
        "c->v[{}] = {} ? {}({}) : {}({});",
        bits(word, 0, 5),
        crate::gpr::cond_expr(bits(word, 12, 4)),
        ty.su,
        bits(word, 5, 5),
        ty.su,
        bits(word, 16, 5)
    ))
}

pub(crate) fn imm(word: u32) -> Result<String, Unsupported> {
    let t = ftype(word)?;
    if bits(word, 5, 5) != 0 {
        return Err(Unsupported::new("fmov imm5"));
    }
    let imm8 = bits(word, 13, 8);
    let d = bits(word, 0, 5);
    Ok(format!(
        "c->v[{d}] = {};",
        hx(vfp_expand_imm(imm8, 32 << t))
    ))
}

pub(crate) fn fixed(word: u32) -> Result<String, Unsupported> {
    let sf = bits(word, 31, 1);
    let t = bits(word, 22, 2);
    let rmode = bits(word, 19, 2);
    let opc = bits(word, 16, 3);
    let scale = bits(word, 10, 6);
    let n = bits(word, 5, 5);
    let d = bits(word, 0, 5);
    if t > 1 {
        return Err(Unsupported::new("fixed type"));
    }
    if sf == 0 && scale < 32 {
        return Err(Unsupported::new("fixed scale"));
    }
    let ty = fp_ty(t)?;
    let fb = 64 - scale;
    let ib = if sf == 0 { 32 } else { 64 };
    if rmode == 0 && (opc == 2 || opc == 3) {
        let src = if sf == 0 { w(n) } else { x(n) };
        return Ok(format!(
            "{}({d}, fromint_{}(c, {src}, {ib}, {}, {fb}));",
            ty.set,
            ty.f,
            opc & 1
        ));
    }
    if rmode == 3 && opc <= 1 {
        return Ok(set_reg(
            sf,
            d,
            &format!("toint_{}(c, {}({n}), 3, {fb}, {ib}, {opc})", ty.f, ty.sf),
            false,
        ));
    }
    Err(Unsupported::new("fixed opcode"))
}

pub(crate) fn int_fp(word: u32) -> Result<String, Unsupported> {
    let sf = bits(word, 31, 1);
    let t = bits(word, 22, 2);
    let rmode = bits(word, 19, 2);
    let opc = bits(word, 16, 3);
    let n = bits(word, 5, 5);
    let d = bits(word, 0, 5);
    if opc == 6 || opc == 7 {
        if t == 2 && sf != 0 && rmode == 1 {
            return Ok(if opc == 6 {
                set_reg(1, d, &format!("VHI64({n})"), false)
            } else {
                format!("VHI64({d}) = {};", x(n))
            });
        }
        if rmode != 0 || t != sf || t > 1 {
            return Err(Unsupported::new("fmov general"));
        }
        if opc == 6 {
            let src = if sf != 0 {
                format!("VS64({n})")
            } else {
                format!("VS32({n})")
            };
            return Ok(set_reg(sf, d, &src, false));
        }
        let src = if sf != 0 { x(n) } else { w(n) };
        return Ok(format!("c->v[{d}] = {src};"));
    }
    if t > 1 {
        return Err(Unsupported::new("fp int type"));
    }
    let ty = fp_ty(t)?;
    let ib = if sf == 0 { 32 } else { 64 };
    if opc == 2 || opc == 3 {
        if rmode != 0 {
            return Err(Unsupported::new("cvtf rmode"));
        }
        let src = if sf != 0 { x(n) } else { w(n) };
        return Ok(format!(
            "{}({d}, fromint_{}(c, {src}, {ib}, {}, 0));",
            ty.set,
            ty.f,
            opc & 1
        ));
    }
    let rm = if opc == 4 || opc == 5 {
        if rmode != 0 {
            return Err(Unsupported::new("fcvta rmode"));
        }
        4
    } else {
        rmode
    };
    Ok(set_reg(
        sf,
        d,
        &format!(
            "toint_{}(c, {}({n}), {rm}, 0, {ib}, {})",
            ty.f,
            ty.sf,
            opc & 1
        ),
        false,
    ))
}

fn ftype(word: u32) -> Result<u32, Unsupported> {
    let t = bits(word, 22, 2);
    if t > 1 {
        Err(Unsupported::new("fp type"))
    } else {
        Ok(t)
    }
}

pub(crate) fn crc(word: u32) -> Result<String, Unsupported> {
    let sf = bits(word, 31, 1);
    let rm = bits(word, 16, 5);
    let c = bits(word, 12, 1);
    let sz = bits(word, 10, 2);
    let rn = bits(word, 5, 5);
    let rd = bits(word, 0, 5);
    if (sz == 3) != (sf != 0) {
        return Err(Unsupported::new("crc size"));
    }
    let val = if sz == 3 { x(rm) } else { w(rm) };
    let name = if c == 0 { "CRC32" } else { "CRC32C" };
    Ok(set_reg(
        0,
        rd,
        &format!("{name}({}, {val}, {})", w(rn), 1u32 << sz),
        false,
    ))
}
