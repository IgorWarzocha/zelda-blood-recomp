//! Ordered scalar accesses have distinct IR so their ordering survives lowering.
use super::common::{field, rsp, rz, wz};
use super::ir::{Expr, Stmt, t};

pub(in crate::native) fn supported(word: u32) -> bool {
    acquire_release(word) || compare_exchange(word)
}

fn acquire_release(word: u32) -> bool {
    // LDAR/STLR, including B/H: Rs and Rt2 are 31, o2=1, o1=0, o0=1.
    word & 0x3fbf_fc00 == 0x089f_fc00
}

fn compare_exchange(word: u32) -> bool {
    // CAS/CASA/CASL/CASAL, including B/H. Paired CASP has o2=0.
    word & 0x3fa0_7c00 == 0x08a0_7c00
}

pub(super) fn load_store(word: u32) -> Option<Vec<Stmt>> {
    if !supported(word) {
        return None;
    }
    let size = 1 << field(word, 30, 2);
    let rn = field(word, 5, 5);
    let rt = field(word, 0, 5);
    let mut out = vec![Stmt::Let(0, rsp(rn))];
    if compare_exchange(word) {
        let rs = field(word, 16, 5);
        out.push(Stmt::Let(
            1,
            Expr::AtomicCas {
                size,
                addr: Box::new(t(0)),
                expected: Box::new(rz(rs)),
                value: Box::new(rz(rt)),
            },
        ));
        wz(&mut out, rs, t(1));
    } else if field(word, 22, 1) != 0 {
        // Retain the atomic access even when Rt is the zero register.
        out.push(Stmt::Let(
            1,
            Expr::AtomicLoad {
                size,
                addr: Box::new(t(0)),
            },
        ));
        wz(&mut out, rt, t(1));
    } else {
        out.push(Stmt::AtomicStore {
            size,
            addr: t(0),
            value: rz(rt),
        });
    }
    Some(out)
}
