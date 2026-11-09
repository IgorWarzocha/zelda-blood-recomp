//! AdvSIMD shift by an immediate.

use cpu::Lop;

use crate::Unsupported;
use crate::bits::bits;
use crate::simd::emit::{fp_ty, lanes, same, sl_gen, vq, vr, vs, vu, vw};

pub(crate) fn shift_imm(word: u32, scalar: bool) -> Result<String, Unsupported> {
    let mut q = bits(word, 30, 1);
    let u = bits(word, 29, 1);
    let immh = bits(word, 19, 4);
    let immb = bits(word, 16, 3);
    let opc = bits(word, 11, 5);
    let n = bits(word, 5, 5);
    let d = bits(word, 0, 5);
    if immh == 0 {
        return Err(Unsupported::new("shift immh"));
    }
    let sz = 31u32 - immh.leading_zeros();
    let es = 8u32 << sz;
    let ih = (immh << 3) | immb;
    let rsh = 2 * es - ih;
    let lsh = ih - es;
    if scalar {
        q = 1;
    }
    let ne = if scalar { 1 } else { lanes(q, sz) };
    if opc == 0b11100 || opc == 0b11111 {
        return fixed(scalar, q, u, sz, es, rsh, opc, n, d);
    }
    if (0b10000..=0b10011).contains(&opc) {
        return narrow(scalar, q, u, sz, rsh, opc, n, d);
    }
    if opc == 0b10100 {
        if scalar || sz == 3 {
            return Err(Unsupported::new("sshll"));
        }
        let ne = 8 >> sz;
        return Ok(sl_gen(
            &super::emit::lane(Lop::Shlli, u != 0),
            sz,
            ne,
            d,
            sz + 1,
            0,
            0,
            n,
            sz,
            q * ne,
            -1,
            0,
            0,
            -1,
            lsh as u64,
        ));
    }
    if sz == 3 && q == 0 {
        return Err(Unsupported::new("shift 1d"));
    }
    if scalar && sz != 3 && opc != 0b01100 && opc != 0b01110 {
        return Err(Unsupported::new("scalar shift size"));
    }
    let ty = vu(sz)?;
    let sy = vs(sz)?;
    if opc == 0 || opc == 2 {
        let src = vr(ty, n);
        let expr = if u != 0 {
            if rsh >= es {
                format!("({ty}){{}}")
            } else {
                format!("({src} >> {rsh})")
            }
        } else {
            let amount = rsh.min(es - 1);
            format!("({ty})({} >> {amount})", vr(sy, n))
        };
        let expr = if opc == 2 {
            format!("{} + {expr}", vr(ty, d))
        } else {
            expr
        };
        return Ok(if scalar {
            format!("c->v[{d}] = (uint64_t)(({expr})[0]);")
        } else {
            vw(ty, q, d, &expr)
        });
    }
    if opc == 4 || opc == 6 {
        let op = if opc == 4 { Lop::Rshri } else { Lop::Rsrai };
        return Ok(same(
            &super::emit::lane(op, u != 0),
            sz,
            ne,
            d,
            n,
            -1,
            rsh as u64,
            -1,
        ));
    }
    if opc == 8 {
        if u == 0 {
            return Err(Unsupported::new("sri U"));
        }
        return Ok(same(
            &super::emit::lane(Lop::Sri, false),
            sz,
            ne,
            d,
            n,
            -1,
            rsh as u64,
            -1,
        ));
    }
    if opc == 10 {
        if u != 0 {
            return Ok(same(
                &super::emit::lane(Lop::Sli, false),
                sz,
                ne,
                d,
                n,
                -1,
                lsh as u64,
                -1,
            ));
        }
        let expr = format!("{} << {lsh}", vr(ty, n));
        return Ok(if scalar {
            format!("c->v[{d}] = (uint64_t)(({expr})[0]);")
        } else {
            vw(ty, q, d, &expr)
        });
    }
    if opc == 12 {
        if u == 0 {
            return Err(Unsupported::new("sqshlu U"));
        }
        return Ok(same(
            &super::emit::lane(Lop::Qshlui, false),
            sz,
            ne,
            d,
            n,
            -1,
            lsh as u64,
            -1,
        ));
    }
    if opc == 14 {
        return Ok(same(
            &super::emit::lane(Lop::Qshli, u != 0),
            sz,
            ne,
            d,
            n,
            -1,
            lsh as u64,
            -1,
        ));
    }
    Err(Unsupported::new("shift imm opcode"))
}

fn fixed(
    scalar: bool,
    q: u32,
    u: u32,
    sz: u32,
    es: u32,
    rsh: u32,
    opc: u32,
    n: u32,
    d: u32,
) -> Result<String, Unsupported> {
    if sz < 2 {
        return Err(Unsupported::new("fp16 fixed"));
    }
    if sz == 3 && q == 0 {
        return Err(Unsupported::new("fixed 1d"));
    }
    let ty = fp_ty(sz - 2)?;
    if opc == 0b11100 {
        if scalar {
            return Ok(format!(
                "{}({d}, fromint_{}(c, {}({n}), {es}, {u}, {rsh}));",
                ty.set, ty.f, ty.su
            ));
        }
        return Ok(vw(
            ty.vt,
            q,
            d,
            &format!("vfromint_{}(c, {}, {rsh}, {u})", ty.f, vr(ty.vu, n)),
        ));
    }
    if scalar {
        return Ok(format!(
            "c->v[{d}] = ({})toint_{}(c, {}({n}), 3, {rsh}, {es}, {u});",
            super::emit::ut(sz)?,
            ty.f,
            ty.sf
        ));
    }
    Ok(vw(
        ty.vu,
        q,
        d,
        &format!("vtoint_{}(c, {}, 3, {rsh}, {u})", ty.f, vq(ty.vt, q, n)),
    ))
}

fn narrow(
    scalar: bool,
    q: u32,
    u: u32,
    sz: u32,
    rsh: u32,
    opc: u32,
    n: u32,
    d: u32,
) -> Result<String, Unsupported> {
    if sz == 3 {
        return Err(Unsupported::new("narrow shift size"));
    }
    let ne = if scalar { 1 } else { 8 >> sz };
    let (op, unsigned) = match (opc, u) {
        (0b10000, 0) => (Lop::Shrn, false),
        (0b10001, 0) => (Lop::Rshrn, false),
        (0b10000, 1) => (Lop::Qshrun, false),
        (0b10001, 1) => (Lop::Qrshrun, false),
        (0b10010, 0) => (Lop::Qshrn, false),
        (0b10010, 1) => (Lop::Qshrn, true),
        (0b10011, 0) => (Lop::Qrshrn, false),
        (0b10011, 1) => (Lop::Qrshrn, true),
        _ => return Err(Unsupported::new("narrow shift")),
    };
    if scalar && matches!(op, Lop::Shrn | Lop::Rshrn) {
        return Err(Unsupported::new("scalar shrn"));
    }
    let part = if scalar { 0 } else { q };
    Ok(sl_gen(
        &super::emit::lane(op, unsigned),
        sz,
        ne,
        d,
        sz,
        part * ne,
        part,
        n,
        sz + 1,
        0,
        -1,
        0,
        0,
        -1,
        rsh as u64,
    ))
}
