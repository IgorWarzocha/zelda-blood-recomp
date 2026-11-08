//! AdvSIMD two-register miscellaneous, integer.

use cpu::Lop;

use crate::bits::bits;
use crate::simd::emit::{lanes, same, shuf, sl_gen, vr, vs, vu, vw};
use crate::Unsupported;

pub(crate) fn misc2(word: u32, scalar: bool) -> Result<String, Unsupported> {
    let q = bits(word, 30, 1);
    let u = bits(word, 29, 1);
    let sz = bits(word, 22, 2);
    let opc = bits(word, 12, 5);
    let n = bits(word, 5, 5);
    let d = bits(word, 0, 5);
    if opc >= 0b11000 || matches!(opc, 0b10110 | 0b10111) || (0b01100..=0b01111).contains(&opc) {
        return super::fp_misc::misc2_fp(word, scalar);
    }
    if scalar {
        return misc2_scalar(u, sz, opc, d, n);
    }
    let ne = lanes(q, sz);
    let ty = vu(sz)?;
    let sy = vs(sz)?;
    if opc == 0 || (opc == 1 && u == 0) {
        let gsz = match (u, opc) {
            (0, 0) => 3,
            (1, 0) => 2,
            (0, 1) => 1,
            _ => return Err(Unsupported::new("rev")),
        };
        if sz >= gsz {
            return Err(Unsupported::new("rev"));
        }
        let es = 1u32 << sz;
        let gb = 1u32 << gsz;
        let mut idx = Vec::with_capacity(16);
        for i in 0..16 {
            let g = i / gb * gb;
            let o = i % gb;
            let e = o / es;
            let b = o % es;
            idx.push(g + (gb / es - 1 - e) * es + b);
        }
        let src = vr("vu8", n);
        return Ok(vw("vu8", q, d, &shuf(&src, &src, &idx)));
    }
    if sz == 3 && q == 0 && !matches!(opc, 0b10010 | 0b10100 | 0b10011) {
        return Err(Unsupported::new("misc 1d"));
    }
    if opc == 2 || opc == 6 {
        if sz == 3 {
            return Err(Unsupported::new("addlp size"));
        }
        return Ok(format!(
            "sl_addlp(c, {u}, {}, {q}, {sz}, {d}, {n});",
            u32::from(opc == 6)
        ));
    }
    if opc == 3 {
        let op = if u != 0 { Lop::Usqadd } else { Lop::Suqadd };
        return Ok(same(&super::emit::lane(op, false), sz, ne, d, n, -1, 0, -1));
    }
    if opc == 4 {
        if sz == 3 {
            return Err(Unsupported::new("clz size"));
        }
        let op = if u != 0 { Lop::Clz } else { Lop::Cls };
        return Ok(same(&super::emit::lane(op, false), sz, ne, d, n, -1, 0, -1));
    }
    if opc == 5 {
        if u == 0 {
            if sz != 0 {
                return Err(Unsupported::new("cnt size"));
            }
            return Ok(same(
                &super::emit::lane(Lop::Cnt, false),
                0,
                ne,
                d,
                n,
                -1,
                0,
                -1,
            ));
        }
        if sz == 0 {
            return Ok(vw("vu64", q, d, &format!("~{}", vr("vu64", n))));
        }
        if sz == 1 {
            return Ok(same(
                &super::emit::lane(Lop::Rbit, false),
                0,
                lanes(q, 0),
                d,
                n,
                -1,
                0,
                -1,
            ));
        }
        return Err(Unsupported::new("not/rbit size"));
    }
    if opc == 7 {
        let op = if u != 0 { Lop::Sqneg } else { Lop::Sqabs };
        return Ok(same(&super::emit::lane(op, false), sz, ne, d, n, -1, 0, -1));
    }
    let a = vr(ty, n);
    let sa = vr(sy, n);
    if opc == 8 {
        let rel = if u != 0 { ">=" } else { ">" };
        return Ok(vw(ty, q, d, &format!("({ty})({sa} {rel} 0)")));
    }
    if opc == 9 {
        let rel = if u != 0 { "<=" } else { "==" };
        return Ok(vw(ty, q, d, &format!("({ty})({sa} {rel} 0)")));
    }
    if opc == 10 && u == 0 {
        return Ok(vw(ty, q, d, &format!("({ty})({sa} < 0)")));
    }
    if opc == 11 {
        if u != 0 {
            return Ok(vw(ty, q, d, &format!("-{a}")));
        }
        let shift = (8 << sz) - 1;
        return Ok(vw(
            ty,
            q,
            d,
            &format!("(({ty}){sa} ^ ({ty})({sa} >> {shift})) - ({ty})({sa} >> {shift})"),
        ));
    }
    if opc == 0b10010 || opc == 0b10100 {
        if sz == 3 {
            return Err(Unsupported::new("xtn size"));
        }
        let op = match (opc, u) {
            (0b10010, 0) => Lop::Xtn,
            (0b10010, 1) => Lop::Sqxtun,
            (0b10100, 0) => Lop::Sqxtn,
            _ => Lop::Uqxtn,
        };
        let ne = 8 >> sz;
        return Ok(sl_gen(
            &super::emit::lane(op, false),
            sz,
            ne,
            d,
            sz,
            q * ne,
            q,
            n,
            sz + 1,
            0,
            -1,
            0,
            0,
            -1,
            0,
        ));
    }
    if opc == 0b10011 && u != 0 {
        if sz == 3 {
            return Err(Unsupported::new("shll size"));
        }
        let ne = 8 >> sz;
        return Ok(sl_gen(
            &super::emit::lane(Lop::Shll, false),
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
            0,
        ));
    }
    Err(Unsupported::new("misc2 opcode"))
}

fn misc2_scalar(u: u32, sz: u32, opc: u32, d: u32, n: u32) -> Result<String, Unsupported> {
    if opc == 3 {
        let op = if u != 0 { Lop::Usqadd } else { Lop::Suqadd };
        return Ok(same(&super::emit::lane(op, false), sz, 1, d, n, -1, 0, -1));
    }
    if opc == 7 {
        let op = if u != 0 { Lop::Sqneg } else { Lop::Sqabs };
        return Ok(same(&super::emit::lane(op, false), sz, 1, d, n, -1, 0, -1));
    }
    if opc == 0b10010 || opc == 0b10100 {
        if sz == 3 || (opc == 0b10010 && u == 0) {
            return Err(Unsupported::new("scalar xtn"));
        }
        let op = match (opc, u) {
            (0b10010, 1) => Lop::Sqxtun,
            (0b10100, 0) => Lop::Sqxtn,
            (0b10100, 1) => Lop::Uqxtn,
            _ => return Err(Unsupported::new("scalar xtn")),
        };
        return Ok(sl_gen(
            &super::emit::lane(op, false),
            sz,
            1,
            d,
            sz,
            0,
            0,
            n,
            sz + 1,
            0,
            -1,
            0,
            0,
            -1,
            0,
        ));
    }
    if sz != 3 {
        return Err(Unsupported::new("scalar misc size"));
    }
    let a = format!("VS64({n})");
    let sa = format!("(int64_t)VS64({n})");
    if opc == 8 {
        let rel = if u != 0 { ">=" } else { ">" };
        return Ok(format!("c->v[{d}] = ({sa} {rel} 0) ? ~0ull : 0;"));
    }
    if opc == 9 {
        let rel = if u != 0 { "<=" } else { "==" };
        return Ok(format!("c->v[{d}] = ({sa} {rel} 0) ? ~0ull : 0;"));
    }
    if opc == 10 && u == 0 {
        return Ok(format!("c->v[{d}] = ({sa} < 0) ? ~0ull : 0;"));
    }
    if opc == 11 {
        return Ok(if u != 0 {
            format!("c->v[{d}] = (uint64_t)-{a};")
        } else {
            format!("c->v[{d}] = ({sa} < 0) ? (uint64_t)-{a} : {a};")
        });
    }
    Err(Unsupported::new("scalar misc opcode"))
}
