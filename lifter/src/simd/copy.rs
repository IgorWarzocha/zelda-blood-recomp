//! AdvSIMD copy, permute, extract, and table lookups.

use crate::bits::bits;
use crate::gpr::{set_reg, x};
use crate::simd::emit::{shuf, vr, vu, vw};
use crate::Unsupported;

pub(crate) fn scalar_copy(word: u32) -> Result<String, Unsupported> {
    if bits(word, 29, 1) != 0 || bits(word, 11, 4) != 0 {
        return Err(Unsupported::new("scalar copy"));
    }
    let (sz, idx) = imm5(bits(word, 16, 5))?;
    if sz > 3 {
        return Err(Unsupported::new("scalar dup size"));
    }
    let d = bits(word, 0, 5);
    let n = bits(word, 5, 5);
    Ok(format!(
        "c->v[{d}] = (({} *)&c->v[{n}])[{idx}];",
        lane_ty(sz)
    ))
}

pub(crate) fn copy(word: u32) -> Result<String, Unsupported> {
    let q = bits(word, 30, 1);
    let op = bits(word, 29, 1);
    let imm5_raw = bits(word, 16, 5);
    let imm4 = bits(word, 11, 4);
    let d = bits(word, 0, 5);
    let n = bits(word, 5, 5);
    let (sz, idx) = imm5(imm5_raw)?;
    if sz > 3 {
        return Err(Unsupported::new("copy size"));
    }
    let ty = vu(sz)?;
    if op != 0 {
        if q == 0 {
            return Err(Unsupported::new("ins elem Q"));
        }
        let idx2 = imm4 >> sz;
        return Ok(format!(
            "(({} *)&c->v[{d}])[{idx}] = (({} *)&c->v[{n}])[{idx2}];",
            lane_ty(sz),
            lane_ty(sz)
        ));
    }
    if imm4 == 0 {
        if sz == 3 && q == 0 {
            return Err(Unsupported::new("dup 1d"));
        }
        let nl = 16 >> sz;
        let idx = vec![idx; nl as usize];
        let src = vr(ty, n);
        return Ok(vw(ty, q, d, &shuf(&src, &src, &idx)));
    }
    if imm4 == 1 {
        if sz == 3 && q == 0 {
            return Err(Unsupported::new("dup 1d"));
        }
        return Ok(vw(
            ty,
            q,
            d,
            &format!("({ty}){{}} + ({}){}", unsigned_ty(sz)?, x(n)),
        ));
    }
    if imm4 == 3 {
        if q == 0 {
            return Err(Unsupported::new("ins Q"));
        }
        return Ok(format!(
            "(({} *)&c->v[{d}])[{idx}] = ({}){};",
            lane_ty(sz),
            unsigned_ty(sz)?,
            x(n)
        ));
    }
    if imm4 == 5 {
        if sz >= 2 + q {
            return Err(Unsupported::new("smov size"));
        }
        let st = ["int8_t", "int16_t", "int32_t"][sz as usize];
        return Ok(set_reg(
            q,
            d,
            &format!(
                "(uint64_t)(int64_t)({st})(({} *)&c->v[{n}])[{idx}]",
                lane_ty(sz)
            ),
            false,
        ));
    }
    if imm4 == 7 {
        if (q != 0 && sz != 3) || (q == 0 && sz == 3) {
            return Err(Unsupported::new("umov size"));
        }
        return Ok(set_reg(
            q,
            d,
            &format!("(({} *)&c->v[{n}])[{idx}]", lane_ty(sz)),
            false,
        ));
    }
    Err(Unsupported::new("copy imm4"))
}

pub(crate) fn permute(word: u32) -> Result<String, Unsupported> {
    let q = bits(word, 30, 1);
    let sz = bits(word, 22, 2);
    let m = bits(word, 16, 5);
    let opc = bits(word, 12, 3);
    let n = bits(word, 5, 5);
    let d = bits(word, 0, 5);
    if opc == 0 || opc == 4 || (sz == 3 && q == 0) {
        return Err(Unsupported::new("permute"));
    }
    let ne = super::emit::lanes(q, sz);
    let nl = 16 >> sz;
    let part = opc >> 2;
    let kind = opc & 3;
    let mut idx = Vec::new();
    for i in 0..ne {
        let lane = if kind == 1 {
            let j = 2 * i + part;
            if j < ne {
                j
            } else {
                nl + j - ne
            }
        } else if kind == 2 {
            let p = i & !1;
            if (i & 1) == 0 {
                p + part
            } else {
                nl + p + part
            }
        } else {
            let base = part * ne / 2;
            if (i & 1) == 0 {
                base + i / 2
            } else {
                nl + base + i / 2
            }
        };
        idx.push(lane);
    }
    idx.extend(std::iter::repeat(0).take((nl - ne) as usize));
    let ty = vu(sz)?;
    let a = vr(ty, n);
    let b = vr(ty, m);
    Ok(vw(ty, q, d, &shuf(&a, &b, &idx)))
}

pub(crate) fn ext(word: u32) -> Result<String, Unsupported> {
    let q = bits(word, 30, 1);
    let m = bits(word, 16, 5);
    let imm4 = bits(word, 11, 4);
    let n = bits(word, 5, 5);
    let d = bits(word, 0, 5);
    if bits(word, 22, 2) != 0 || (q == 0 && imm4 >= 8) {
        return Err(Unsupported::new("ext"));
    }
    let idx: Vec<u32> = if q != 0 {
        (0..16).map(|i| imm4 + i).collect()
    } else {
        let mut idx: Vec<u32> = (0..8)
            .map(|i| {
                if imm4 + i < 8 {
                    imm4 + i
                } else {
                    16 + imm4 + i - 8
                }
            })
            .collect();
        idx.extend(std::iter::repeat(0).take(8));
        idx
    };
    let a = vr("vu8", n);
    let b = vr("vu8", m);
    Ok(vw("vu8", q, d, &shuf(&a, &b, &idx)))
}

pub(crate) fn tbl(word: u32) -> Result<String, Unsupported> {
    if bits(word, 22, 2) != 0 {
        return Err(Unsupported::new("tbl op2"));
    }
    Ok(format!(
        "sv_tbl(c, {}, {}, {}, {}, {}, {});",
        bits(word, 30, 1),
        bits(word, 13, 2),
        bits(word, 12, 1),
        bits(word, 0, 5),
        bits(word, 5, 5),
        bits(word, 16, 5)
    ))
}

fn imm5(imm5: u32) -> Result<(u32, u32), Unsupported> {
    if (imm5 & 15) == 0 {
        return Err(Unsupported::new("copy imm5"));
    }
    let sz = imm5.trailing_zeros();
    Ok((sz, imm5 >> (sz + 1)))
}

fn lane_ty(sz: u32) -> &'static str {
    ["uint8_t", "sa16", "sa32", "sa64"][sz as usize]
}

fn unsigned_ty(sz: u32) -> Result<&'static str, Unsupported> {
    super::emit::ut(sz)
}
