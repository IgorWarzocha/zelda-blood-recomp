//! Bit-preserving GPR/scalar-vector transfers, without host FP operations.
use super::common::{field, rz, width, wz};
use super::ir::{Stmt, c, vhi, vlo};

pub(super) fn fmov(w: u32) -> Option<Vec<Stmt>> {
    // Reject numeric conversions, fixed-point forms and reserved encodings.
    if w & 0x7f20_fc00 != 0x1e20_0000 {
        return None;
    }
    let opcode = field(w, 16, 3);
    if !matches!(opcode, 6 | 7) {
        return None;
    }
    let sf = field(w, 31, 1) != 0;
    let high = match (sf, field(w, 22, 2), field(w, 19, 2)) {
        (false, 0, 0) | (true, 1, 0) => false,
        (true, 2, 1) => true,
        _ => return None,
    };
    let source = field(w, 5, 5);
    let destination = field(w, 0, 5);
    let mut out = Vec::new();
    if opcode == 6 {
        // GPR 31 is ZR, while vector 31 is an ordinary vector register.
        let value = if high { vhi(source) } else { vlo(source) };
        wz(&mut out, destination, width(value, sf));
    } else {
        out.push(Stmt::SetV {
            reg: destination as u8,
            hi: high,
            value: width(rz(source), sf),
        });
        if !high {
            // Scalar writes clear the rest of V; a D[1] write preserves D[0].
            out.push(Stmt::SetV {
                reg: destination as u8,
                hi: true,
                value: c(0),
            });
        }
    }
    Some(out)
}
