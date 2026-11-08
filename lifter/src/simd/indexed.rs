//! AdvSIMD indexed-element instructions.

use cpu::Lop;

use crate::bits::bits;
use crate::simd::emit::{fp_ty, lanes, same, shuf, sl_gen, vq, vr, vu, vw};
use crate::Unsupported;

pub(crate) fn indexed(word: u32, scalar: bool) -> Result<String, Unsupported> {
    let q = bits(word, 30, 1);
    let u = bits(word, 29, 1);
    let sz = bits(word, 22, 2);
    let l = bits(word, 21, 1);
    let mbit = bits(word, 20, 1);
    let rm = bits(word, 16, 4);
    let opc = bits(word, 12, 4);
    let h = bits(word, 11, 1);
    let n = bits(word, 5, 5);
    let d = bits(word, 0, 5);
    let fp = matches!(opc, 1 | 5 | 9) && !(u != 0 && opc != 9);
    if fp {
        return indexed_fp(scalar, q, u, sz, l, mbit, rm, opc, h, n, d);
    }
    let (idx, m) = if sz == 1 {
        ((h << 2) | (l << 1) | mbit, rm)
    } else if sz == 2 {
        ((h << 1) | l, (mbit << 4) | rm)
    } else {
        return Err(Unsupported::new("indexed size"));
    };
    let ty = vu(sz)?;
    if scalar {
        let op = match (u, opc) {
            (0, 3) => Lop::Sqdmlal,
            (0, 7) => Lop::Sqdmlsl,
            (0, 11) => Lop::Sqdmull,
            (0, 12) => Lop::Sqdmulh,
            (0, 13) => Lop::Sqrdmulh,
            _ => return Err(Unsupported::new("scalar indexed")),
        };
        let wide = !matches!(op, Lop::Sqdmulh | Lop::Sqrdmulh);
        return Ok(sl_gen(
            &super::emit::lane(op, false),
            sz,
            1,
            d,
            if wide { sz + 1 } else { sz },
            0,
            0,
            n,
            sz,
            0,
            m as i32,
            sz,
            0,
            idx as i32,
            0,
        ));
    }
    let ne = lanes(q, sz);
    let src = vr(ty, m);
    let el = shuf(&src, &src, &vec![idx; (16 >> sz) as usize]);
    if (u, opc) == (0, 8) {
        return Ok(vw(ty, q, d, &format!("{} * {el}", vr(ty, n))));
    }
    if (u, opc) == (1, 0) || (u, opc) == (1, 4) {
        let sign = if opc == 0 { "+" } else { "-" };
        return Ok(vw(
            ty,
            q,
            d,
            &format!("{} {sign} {} * {el}", vr(ty, d), vr(ty, n)),
        ));
    }
    if (u, opc) == (0, 12) || (u, opc) == (0, 13) {
        let op = if opc == 12 {
            Lop::Sqdmulh
        } else {
            Lop::Sqrdmulh
        };
        return Ok(same(
            &super::emit::lane(op, false),
            sz,
            ne,
            d,
            n,
            m as i32,
            0,
            idx as i32,
        ));
    }
    let (op, saturating) = match opc {
        2 => (Lop::Mlal, false),
        6 => (Lop::Mlsl, false),
        10 => (Lop::Mull, false),
        3 => (Lop::Sqdmlal, true),
        7 => (Lop::Sqdmlsl, true),
        11 => (Lop::Sqdmull, true),
        _ => return Err(Unsupported::new("indexed opcode")),
    };
    if u != 0 && saturating {
        return Err(Unsupported::new("indexed opcode"));
    }
    let ne = 8 >> sz;
    Ok(sl_gen(
        &super::emit::lane(op, u != 0 && !saturating),
        sz,
        ne,
        d,
        sz + 1,
        0,
        0,
        n,
        sz,
        q * ne,
        m as i32,
        sz,
        0,
        idx as i32,
        0,
    ))
}

fn indexed_fp(
    scalar: bool,
    q: u32,
    u: u32,
    sz: u32,
    l: u32,
    mbit: u32,
    rm: u32,
    opc: u32,
    h: u32,
    n: u32,
    d: u32,
) -> Result<String, Unsupported> {
    if sz < 2 {
        return Err(Unsupported::new("fp16 indexed"));
    }
    let fsz = sz & 1;
    let idx = if fsz != 0 {
        if l != 0 {
            return Err(Unsupported::new("indexed L"));
        }
        h
    } else {
        (h << 1) | l
    };
    let m = (mbit << 4) | rm;
    if !scalar && fsz != 0 && q == 0 {
        return Err(Unsupported::new("indexed 2d Q"));
    }
    let ty = fp_ty(fsz)?;
    if scalar {
        let el = format!("{}[{idx}]", vr(ty.vt, m));
        if opc == 9 {
            let name = if u != 0 { "FOP_MULX" } else { "FOP_MUL" };
            return Ok(format!(
                "{}({d}, op_{}(c, {name}, {}({n}), {el}, 0));",
                ty.set, ty.f, ty.sf
            ));
        }
        let x = if opc == 1 {
            format!("{}({n})", ty.sf)
        } else {
            format!("neg_{}({}({n}))", ty.f, ty.sf)
        };
        return Ok(format!(
            "{}({d}, op_{}(c, FOP_MADD, {}({d}), {x}, {el}));",
            ty.set, ty.f, ty.sf
        ));
    }
    let el = format!("vsplat_{}({}, {idx}, {q})", ty.f, vr(ty.vt, m));
    if opc == 9 {
        let name = if u != 0 { "FOP_MULX" } else { "FOP_MUL" };
        return Ok(format!(
            "SV_FOP_{}({name}, {q}, {d}, {}, {el}, ({}){{}});",
            ty.f.to_uppercase(),
            vq(ty.vt, q, n),
            ty.vt
        ));
    }
    let x = if opc == 1 {
        vq(ty.vt, q, n)
    } else {
        format!("vneg_{}({})", ty.f, vq(ty.vt, q, n))
    };
    Ok(format!(
        "SV_FOP_{}(FOP_MADD, {q}, {d}, {}, {x}, {el});",
        ty.f.to_uppercase(),
        vq(ty.vt, q, d)
    ))
}
