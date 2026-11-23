//! Switchable replacement words and scene projection attached to original PCs.
use super::{
    CodeSpace, Continuations,
    a64::ir::{Control, Insn},
    discover::route_insn,
};
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub struct Patch {
    pub switch: u32,
    pub original: u32,
    pub replacements: Vec<u32>,
}

#[derive(Clone, Debug)]
pub struct Projection {
    pub pc: u64,
    pub switch: u32,
    pub original: u32,
    pub manager: u8,
    pub index: u8,
    pub view: u8,
    pub kind: u8,
    pub vector: u8,
    pub layout: [u16; 8],
}

pub(super) fn decode(
    space: &CodeSpace<'_>,
    controls: &Continuations,
) -> Result<BTreeMap<u64, Vec<Insn>>, String> {
    if let Some(p) = &controls.projection {
        if space.word(p.pc) != Some(p.original) {
            return Err(format!("{:#x}: projection original word mismatch", p.pc));
        }
        let original = route_insn(p.pc, p.original)?;
        if original.control() != Control::Fallthrough {
            return Err(format!(
                "{:#x}: projection site is not a fallthrough instruction",
                p.pc
            ));
        }
    }
    let mut result = BTreeMap::new();
    for (&pc, patch) in &controls.patches {
        let check =
            |word| route_insn(pc, word).map_err(|e| format!("{pc:#x} patch word {word:08x}: {e}"));
        if space.word(pc) != Some(patch.original) {
            return Err(format!("{pc:#x}: patch original word mismatch"));
        }
        if !matches!(
            check(patch.original)?.control(),
            Control::Fallthrough | Control::Call(_)
        ) {
            return Err(format!("{pc:#x}: unsupported original patch control"));
        }
        let decoded = patch
            .replacements
            .iter()
            .copied()
            .map(check)
            .collect::<Result<Vec<_>, _>>()?;
        if !decoded
            .iter()
            .enumerate()
            .all(|(i, insn)| match insn.control() {
                Control::Fallthrough => true,
                Control::Call(_) => i + 1 == decoded.len(),
                _ => false,
            })
        {
            return Err(format!(
                "{pc:#x}: only a final BL can transfer control in a patch"
            ));
        }
        result.insert(pc, decoded);
    }
    Ok(result)
}
