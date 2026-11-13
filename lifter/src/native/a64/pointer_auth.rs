//! The recompiler continuation ABI carries unsigned guest code/data pointers.
//! PAC/AUT/XPAC therefore preserve pointer bits across both native and baseline
//! entries. PACGA is a distinct guest-visible hash operation, not this protocol.
use super::common::{field, rz};
use super::ir::{Expr, Stmt, c, t};

pub(in crate::native) fn hint(word: u32) -> bool {
    matches!(
        word,
        0xd503_20ff // XPACLRI
            | 0xd503_211f | 0xd503_215f // PACIA1716, PACIB1716
            | 0xd503_219f | 0xd503_21df // AUTIA1716, AUTIB1716
            | 0xd503_231f | 0xd503_233f // PACIAZ, PACIASP
            | 0xd503_235f | 0xd503_237f // PACIBZ, PACIBSP
            | 0xd503_239f | 0xd503_23bf // AUTIAZ, AUTIASP
            | 0xd503_23df | 0xd503_23ff // AUTIBZ, AUTIBSP
    )
}

pub(super) fn branch(pc: u64, word: u32) -> Option<Vec<Stmt>> {
    if matches!(word, 0xd65f_0bff | 0xd65f_0fff) {
        return Some(vec![Stmt::Return(Expr::Reg(30))]);
    }
    // Two-register forms take their modifier in Rm; Z forms encode Rm=31.
    // Neither modifier participates in the unsigned-pointer representation.
    let two_register = matches!(
        word & 0xffff_fc00,
        0xd71f_0800 | 0xd71f_0c00 | 0xd73f_0800 | 0xd73f_0c00
    );
    let zero_modifier = matches!(
        word & 0xffff_fc1f,
        0xd61f_081f | 0xd61f_0c1f | 0xd63f_081f | 0xd63f_0c1f
    );
    if !two_register && !zero_modifier {
        return None;
    }
    let target = rz(field(word, 5, 5));
    Some(if word & (1 << 21) != 0 {
        vec![
            Stmt::Let(0, target),
            Stmt::SetReg(30, c(pc + 4)),
            Stmt::CallIndirect(t(0)),
        ]
    } else {
        vec![Stmt::JumpIndirect(target)]
    })
}
