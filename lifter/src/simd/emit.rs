//! Names and helper calls shared by the portable SIMD lowerer.
//!
//! Lane and FP opcode spellings are the C macros in `runtime/simd.h`. The
//! discriminants are the ones `cpu` already publishes.

use std::borrow::Cow;

use crate::bits::hx;
use crate::Unsupported;

pub(crate) struct FpTy {
    pub f: &'static str,
    pub vt: &'static str,
    pub vu: &'static str,
    pub sf: &'static str,
    pub su: &'static str,
    pub set: &'static str,
}

pub(crate) fn fp_ty(sz: u32) -> Result<FpTy, Unsupported> {
    match sz {
        0 => Ok(FpTy {
            f: "s",
            vt: "vf32",
            vu: "vu32",
            sf: "VSF32",
            su: "VS32",
            set: "FP_SETS",
        }),
        1 => Ok(FpTy {
            f: "d",
            vt: "vf64",
            vu: "vu64",
            sf: "VSF64",
            su: "VS64",
            set: "FP_SETD",
        }),
        _ => Err(Unsupported::new("fp type")),
    }
}

pub(crate) fn lane(op: cpu::Lop, unsigned: bool) -> Cow<'static, str> {
    let name = match op {
        cpu::Lop::Sqadd => "LOP_SQADD",
        cpu::Lop::Uqadd => "LOP_UQADD",
        cpu::Lop::Sqsub => "LOP_SQSUB",
        cpu::Lop::Uqsub => "LOP_UQSUB",
        cpu::Lop::Suqadd => "LOP_SUQADD",
        cpu::Lop::Usqadd => "LOP_USQADD",
        cpu::Lop::Shl => "LOP_SHL",
        cpu::Lop::Rshl => "LOP_RSHL",
        cpu::Lop::Qshl => "LOP_QSHL",
        cpu::Lop::Qrshl => "LOP_QRSHL",
        cpu::Lop::Shli => "LOP_SHLI",
        cpu::Lop::Qshli => "LOP_QSHLI",
        cpu::Lop::Qshlui => "LOP_QSHLUI",
        cpu::Lop::Shri => "LOP_SHRI",
        cpu::Lop::Rshri => "LOP_RSHRI",
        cpu::Lop::Srai => "LOP_SRAI",
        cpu::Lop::Rsrai => "LOP_RSRAI",
        cpu::Lop::Sri => "LOP_SRI",
        cpu::Lop::Sli => "LOP_SLI",
        cpu::Lop::Sqdmulh => "LOP_SQDMULH",
        cpu::Lop::Sqrdmulh => "LOP_SQRDMULH",
        cpu::Lop::Pmul => "LOP_PMUL",
        cpu::Lop::Sqabs => "LOP_SQABS",
        cpu::Lop::Sqneg => "LOP_SQNEG",
        cpu::Lop::Abs => "LOP_ABS",
        cpu::Lop::Neg => "LOP_NEG",
        cpu::Lop::Cls => "LOP_CLS",
        cpu::Lop::Clz => "LOP_CLZ",
        cpu::Lop::Cnt => "LOP_CNT",
        cpu::Lop::Rbit => "LOP_RBIT",
        cpu::Lop::Urecpe => "LOP_URECPE",
        cpu::Lop::Ursqrte => "LOP_URSQRTE",
        cpu::Lop::Hadd => "LOP_HADD",
        cpu::Lop::Rhadd => "LOP_RHADD",
        cpu::Lop::Hsub => "LOP_HSUB",
        cpu::Lop::Abd => "LOP_ABD",
        cpu::Lop::Aba => "LOP_ABA",
        cpu::Lop::Addl => "LOP_ADDL",
        cpu::Lop::Subl => "LOP_SUBL",
        cpu::Lop::Abdl => "LOP_ABDL",
        cpu::Lop::Abal => "LOP_ABAL",
        cpu::Lop::Mlal => "LOP_MLAL",
        cpu::Lop::Mlsl => "LOP_MLSL",
        cpu::Lop::Mull => "LOP_MULL",
        cpu::Lop::Addw => "LOP_ADDW",
        cpu::Lop::Subw => "LOP_SUBW",
        cpu::Lop::Sqdmull => "LOP_SQDMULL",
        cpu::Lop::Sqdmlal => "LOP_SQDMLAL",
        cpu::Lop::Sqdmlsl => "LOP_SQDMLSL",
        cpu::Lop::Pmull => "LOP_PMULL",
        cpu::Lop::Shll => "LOP_SHLL",
        cpu::Lop::Xtn => "LOP_XTN",
        cpu::Lop::Sqxtn => "LOP_SQXTN",
        cpu::Lop::Uqxtn => "LOP_UQXTN",
        cpu::Lop::Sqxtun => "LOP_SQXTUN",
        cpu::Lop::Shrn => "LOP_SHRN",
        cpu::Lop::Rshrn => "LOP_RSHRN",
        cpu::Lop::Qshrn => "LOP_QSHRN",
        cpu::Lop::Qrshrn => "LOP_QRSHRN",
        cpu::Lop::Qshrun => "LOP_QSHRUN",
        cpu::Lop::Qrshrun => "LOP_QRSHRUN",
        cpu::Lop::Addhn => "LOP_ADDHN",
        cpu::Lop::Raddhn => "LOP_RADDHN",
        cpu::Lop::Subhn => "LOP_SUBHN",
        cpu::Lop::Rsubhn => "LOP_RSUBHN",
        cpu::Lop::Shlli => "LOP_SHLLI",
    };
    if unsigned {
        Cow::Owned(format!("{name} | LOP_U"))
    } else {
        Cow::Borrowed(name)
    }
}

pub(crate) fn fop(op: cpu::Fop) -> &'static str {
    match op {
        cpu::Fop::Add => "FOP_ADD",
        cpu::Fop::Sub => "FOP_SUB",
        cpu::Fop::Mul => "FOP_MUL",
        cpu::Fop::Mulx => "FOP_MULX",
        cpu::Fop::Nmul => "FOP_NMUL",
        cpu::Fop::Div => "FOP_DIV",
        cpu::Fop::Abd => "FOP_ABD",
        cpu::Fop::Sqrt => "FOP_SQRT",
        cpu::Fop::Madd => "FOP_MADD",
        cpu::Fop::Recps => "FOP_RECPS",
        cpu::Fop::Rsqrts => "FOP_RSQRTS",
        cpu::Fop::Max => "FOP_MAX",
        cpu::Fop::Min => "FOP_MIN",
        cpu::Fop::Maxnm => "FOP_MAXNM",
        cpu::Fop::Minnm => "FOP_MINNM",
    }
}

pub(crate) fn vu(sz: u32) -> Result<&'static str, Unsupported> {
    match sz {
        0 => Ok("vu8"),
        1 => Ok("vu16"),
        2 => Ok("vu32"),
        3 => Ok("vu64"),
        _ => Err(Unsupported::new("vector size")),
    }
}

pub(crate) fn vs(sz: u32) -> Result<&'static str, Unsupported> {
    match sz {
        0 => Ok("vs8"),
        1 => Ok("vs16"),
        2 => Ok("vs32"),
        3 => Ok("vs64"),
        _ => Err(Unsupported::new("vector size")),
    }
}

pub(crate) fn ut(sz: u32) -> Result<&'static str, Unsupported> {
    match sz {
        0 => Ok("uint8_t"),
        1 => Ok("uint16_t"),
        2 => Ok("uint32_t"),
        3 => Ok("uint64_t"),
        _ => Err(Unsupported::new("vector size")),
    }
}

pub(crate) fn lanes(q: u32, sz: u32) -> u32 {
    (8u32 << q) >> sz
}

pub(crate) fn vr(ty: &str, n: u32) -> String {
    format!("VREG({ty}, {n})")
}

pub(crate) fn vq(ty: &str, q: u32, n: u32) -> String {
    if q == 0 {
        format!("VQ({ty}, 0, {n})")
    } else {
        vr(ty, n)
    }
}

pub(crate) fn vw(ty: &str, q: u32, d: u32, expr: &str) -> String {
    format!("VW({ty}, {q}, {d}, {expr});")
}

pub(crate) fn shuf(a: &str, b: &str, idx: &[u32]) -> String {
    let list = idx
        .iter()
        .map(|index| index.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    format!("SHUF({a}, {b}, {list})")
}

pub(crate) fn u128_lit(value: u128) -> String {
    let lo = value as u64;
    let hi = (value >> 64) as u64;
    if hi == 0 {
        hx(lo)
    } else {
        format!("((u128){} << 64 | {})", hx(hi), hx(lo))
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn sl_gen(
    op: &str,
    sz: u32,
    ne: u32,
    d: u32,
    szd: u32,
    offd: u32,
    keep: u32,
    n: u32,
    szn: u32,
    offn: u32,
    m: i32,
    szm: u32,
    offm: u32,
    bidx: i32,
    bimm: u64,
) -> String {
    format!(
        "sl_gen(c, {op}, {sz}, {ne}, {d}, {szd}, {offd}, {keep}, {n}, {szn}, {offn}, {m}, {szm}, {offm}, {bidx}, {});",
        hx(bimm)
    )
}

pub(crate) fn same(
    op: &str,
    sz: u32,
    ne: u32,
    d: u32,
    n: u32,
    m: i32,
    bimm: u64,
    bidx: i32,
) -> String {
    sl_gen(op, sz, ne, d, sz, 0, 0, n, sz, 0, m, sz, 0, bidx, bimm)
}

/// Lane pairs for UZP, TRN, and ZIP. Padding lanes point at the low half.
pub(crate) fn pair_idx(q: u32, sz: u32) -> (Vec<u32>, Vec<u32>) {
    let ne = lanes(q, sz);
    let nl = 16u32 >> sz;
    let mut src = Vec::with_capacity((ne * 2) as usize);
    for i in 0..ne {
        src.push(i);
    }
    for i in 0..ne {
        src.push(nl + i);
    }
    let mut ev = Vec::new();
    let mut od = Vec::new();
    for k in 0..ne {
        ev.push(src[(2 * k) as usize]);
        od.push(src[(2 * k + 1) as usize]);
    }
    let pad = ne % nl;
    for _ in 0..(nl - ne) {
        ev.push(pad);
        od.push(pad);
    }
    (ev, od)
}

const _: () = {
    assert!(cpu::Lop::Sqadd as i32 == 0);
    assert!(cpu::Lop::Shlli as i32 == 65);
    assert!(cpu::Fop::Add as i32 == 0);
    assert!(cpu::Fop::Minnm as i32 == 14);
    assert!(cpu::LOP_U == 256);
};
