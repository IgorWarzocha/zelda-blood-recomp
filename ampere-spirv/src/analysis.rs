//! Source resource expressions, before runtime type specialization.
use std::collections::BTreeMap;

use crate::{
    Error,
    decode::{Inst, Operand, Val},
    interface::*,
    program,
};

pub fn analyze(control: &[u8], code: &[u8]) -> Result<Analysis, Error> {
    Ok(crate::source::prepare(control, code)?
        .analysis
        .as_ref()
        .clone())
}

pub(crate) fn analyze_program(
    guest: &program::Guest,
    instructions: &[Inst],
    dispatch: &crate::blocks::Plan,
    calls: Option<&BTreeMap<usize, crate::blocks::Call>>,
) -> Analysis {
    let mut banks = constants::Banks::new(guest.stage);
    let mut images = Vec::new();
    let mut metadata_queries = Vec::new();
    let mut sampled_aux_dimensions = Vec::new();
    let mut global_access = 0;
    for (index, instruction) in instructions.iter().enumerate() {
        let raw = guest.words[index];
        if let Some(image) = image_use(raw, index as u32 * 16) {
            if let ImageHandle::Constant { bank: b, byte } = image.handle {
                banks.add(u32::from(b), byte, 8, false, false);
            }
            if metadata_query(guest, instructions, dispatch, index, image) {
                metadata_queries.push(image.instruction);
            }
            if image.opcode == 0xb66
                && (matches!(image.dimension, 1 | 5)
                    // Direct compute volume fetch: XYZ are A, A+1, B;
                    // LOD zero, with no packed offset or MS sample operand.
                    || (guest.stage == crate::Stage::Compute
                        && image.dimension == 2
                        && raw.bits(87, 3) == 1
                        && raw.bits(76, 1) == 0))
                && raw.bits(78, 1) == 0
            {
                sampled_aux_dimensions.push((image.instruction, image.dimension));
            }
            images.push(image);
            continue;
        }
        let mut operand = |operand: Operand| {
            if let Val::CBuf { bank: b, byte } = operand.val {
                banks.add(b, byte, 4, false, true);
            }
        };
        match *instruction {
            Inst::Alu { a, b, c, .. } => {
                operand(a);
                operand(b);
                operand(c);
            }
            Inst::SetPred { a, b, .. } | Inst::Sel { a, b, .. } => {
                operand(a);
                operand(b);
            }
            Inst::CBufLoad {
                bank: b,
                byte,
                words,
                index,
                ..
            } => {
                for word in 0..words {
                    banks.add(b, byte + u32::from(word) * 4, 4, index.is_some(), true);
                }
            }
            Inst::Ldc {
                bank: b,
                offset,
                words,
                flat,
                ..
            } => {
                if flat {
                    for b in 0..CBUF_COUNT as u32 {
                        banks.add(b, 0, 0, true, false);
                    }
                } else {
                    banks.add(b, offset.max(0) as u32, u32::from(words) * 4, true, false);
                }
            }
            Inst::Mem { store, .. } => {
                global_access |= if store { ACCESS_WRITE } else { ACCESS_READ }
            }
            Inst::Atom { .. } => global_access |= ACCESS_READ | ACCESS_WRITE,
            Inst::Native { word, .. } => match word.opcode() {
                0xb82 if word.bits(78, 2) == 2 => {
                    for b in 0..CBUF_COUNT as u32 {
                        banks.add(b, 0, 0, true, false);
                    }
                }
                0xb82 | 0xab9 | 0xabb => {
                    let width = word.bits(73, 3);
                    let bytes = if width < 2 {
                        1
                    } else if width < 4 {
                        2
                    } else {
                        4 << (width - 4)
                    };
                    let (byte, indexed) = if word.opcode() == 0xab9 {
                        (word.bits(38, 16), false)
                    } else {
                        let base_zero = if word.opcode() == 0xb82 {
                            word.bits(24, 8) == 255
                        } else {
                            word.bits(24, 6) == 63
                        };
                        let signed = word.bits(38, 16) as i16 as i32;
                        if base_zero && signed >= 0 {
                            (signed as u32, false)
                        } else {
                            (signed.max(0) as u32, true)
                        }
                    };
                    banks.add(word.bits(54, 5), byte, bytes, indexed, bytes == 4);
                }
                0x630 | 0x631 | 0x634 | 0xa31 | 0xa32 | 0xa10 | 0xa12 | 0xa09 | 0xa19 => {
                    banks.add(word.bits(54, 5), word.bits(38, 16), 4, false, true)
                }
                0xa11 | 0xa24 | 0x624 | 0xa27 | 0x625 => {
                    banks.add(
                        word.bits(54, 5),
                        word.bits(38, 16),
                        if word.opcode() == 0x625 { 8 } else { 4 },
                        false,
                        word.opcode() != 0x625,
                    );
                }
                0x381 | 0x981 | 0xfae => global_access |= ACCESS_READ,
                0x386 | 0x986 => global_access |= ACCESS_WRITE,
                0x98e | 0x9a8 | 0x3a8 | 0x3a9 => global_access |= ACCESS_READ | ACCESS_WRITE,
                _ => {}
            },
            _ => {}
        }
    }
    sampled_aux_queries(guest, &images, &metadata_queries, &mut sampled_aux_dimensions);
    let (
        indexed_global_roots,
        unresolved_global_access,
        _covered,
        image_handle_sources,
        ssbo_hint_slots,
        ssbo_direct_targets,
    ) = indexed::roots(
        &guest.words,
        &instructions,
        dispatch,
        calls,
        guest.info.driver,
    );
    let (constants, native_constants, first_instance_constant, compute_group_reads, mesh_group_reads, constant_read_ranges) = banks.finish();
    Analysis {
        program: guest.info,
        constants,
        native_constants,
        qualified_constant_bytes: None,
        first_instance_constant,
        compute_group_reads,
        mesh_group_reads,
        constant_read_ranges,
        images,
        metadata_queries,
        sampled_aux_dimensions,
        image_handle_sources,
        global_access,
        indexed_global_roots,
        unresolved_global: unresolved_global_access != 0,
        unresolved_global_access,
        ssbo_hint_slots,
        ssbo_direct_targets,
    }
}

/// A direct TXQ may share the bounded class of the same authored texture
/// slot's shaped consumers. The live view and original site membership must
/// still match; in particular TXQ itself does not request an array conversion.
fn sampled_aux_queries(
    guest: &program::Guest,
    images: &[ImageUse],
    metadata_queries: &[u32],
    dimensions: &mut Vec<(u32, u8)>,
) {
    let driver = guest.info.driver;
    let start = driver.texture_start();
    let mut queries = Vec::new();
    for query in images.iter().filter(|usage| usage.opcode == 0xb6f) {
        if metadata_queries.binary_search(&query.instruction).is_ok()
            || !matches!(query.handle, ImageHandle::Constant { bank, byte }
                if bank == driver.handle_bank() && (start..driver.image_start()).contains(&byte)
                     && (byte - start).is_multiple_of(8))
        {
            continue;
        }
        let word = guest.words[query.instruction as usize / 16];
        if word.bits(59, 5) != 0
            || word.bits(76, 14) != 0
            || word.bits(91, 1) != 0
            || word.bits(72, 4) == 0
        {
            continue;
        }
        let mut shaped = images.iter().filter_map(|u| {
            (u.kind == ImageKind::Sampled && u.handle == query.handle)
                .then(|| u.dimension_hint())
                .flatten()
        });
        if let Some(dim @ (1 | 5)) = shaped.next()
            && shaped.all(|other| other == dim)
        {
            queries.push((query.instruction, dim));
        }
    }
    if !queries.is_empty() {
        dimensions.extend(queries);
        dimensions.sort_unstable_by_key(|&(pc, _)| pc);
    }
}

fn metadata_query(
    guest: &program::Guest,
    insts: &[Inst],
    dispatch: &crate::blocks::Plan,
    index: usize,
    usage: ImageUse,
) -> bool {
    // The graphics driver materializes the low word of each texture handle
    // in these immutable C2 slots (host BankProgram::handles).
    if usage.opcode != 0xb6f
        || !matches!(guest.stage, crate::Stage::Vertex | crate::Stage::Fragment)
        || !matches!(usage.handle, ImageHandle::Constant { bank: 2, byte }
            if (0x20..0x120).contains(&byte) && (byte - 0x20).is_multiple_of(8))
    {
        return false;
    }
    let query = guest.words[index];
    if query.bits(59, 5) != 0
        || query.bits(76, 14) != 0
        || query.bits(91, 1) != 0
        || !(1..8).contains(&query.bits(72, 4))
    {
        return false;
    }
    let reg = query.bits(24, 8) as u8;
    if reg == 255 {
        return true;
    }
    // Every legal block entry cuts off the proof. Bound the work per query,
    // and stop at token-control instructions even when decoded as NOP.
    let block = dispatch.steps.partition_point(|step| step.index <= index);
    let start = dispatch.steps[block - 1].index.max(index.saturating_sub(32));
    for at in (start..index).rev() {
        let word = guest.words[at];
        let inst = &insts[at];
        if matches!(inst, Inst::Nop) && word.opcode() != 0x918 {
            break;
        }
        if crate::blocks::preserves_gpr(inst, reg) {
            continue;
        }
        // A potentially clobbering predicated write cannot prove this value.
        if word.predicate() != 7 {
            return false;
        }
        // The preservation check already established that this write can
        // touch reg, including the second lane of a decoded zero span.
        return match word.opcode() {
            0x202 => word.bits(32, 8) == 255,
            0x802 => word.word(1) == 0,
            // Narrow scalar IMAD RZ, RZ, RZ without .X carry-in.
            0x224 => {
                word.bits(24, 8) == 255
                    && word.bits(32, 8) == 255
                    && word.bits(64, 8) == 255
                    && word.bits(72, 1) == 0
                    && word.bits(74, 1) == 0
                    && word.bits(76, 5) == 0
                    && word.bits(81, 3) == 7
            }
            _ => matches!(inst, Inst::ZeroRegs { .. }),
        };
    }
    false
}

pub(crate) mod constants;
mod indexed;

pub(crate) fn image_use(word: crate::instruction::Word, instruction: u32) -> Option<ImageUse> {
    let op = word.opcode();
    let (kind, access) = match op {
        0xb97 => (ImageKind::Storage, ACCESS_READ),
        0xb9b => (
            ImageKind::Storage,
            ACCESS_WRITE
                | if word.bits(72, 4) != 15 {
                    ACCESS_READ
                } else {
                    0
                },
        ),
        0x593 | 0x59f => (ImageKind::Storage, ACCESS_READ | ACCESS_WRITE),
        0xb60 | 0xf60 | 0x361 | 0xb63 | 0xf63 | 0xb69 | 0xf69 | 0x36a | 0xb66 | 0xf66 | 0x367
        | 0xb6c | 0xf6c | 0xb6f | 0x370 => (ImageKind::Sampled, ACCESS_READ),
        _ => return None,
    };
    let handle = match op {
        0xf60 | 0xf63 | 0xf69 | 0xf66 | 0xf6c => ImageHandle::Register {
            index: word.bits(40, 6) as u8,
            uniform: true,
        },
        0x361 => ImageHandle::Register {
            index: crate::texture::operands(word).handle?,
            uniform: false,
        },
        0x367 => ImageHandle::Register {
            index: {
                let count = [1u32, 2, 3, 0, 0, 3, 0, 0][word.bits(61, 3) as usize];
                let in_a = (count + 1).div_ceil(2);
                (word.bits(32, 8) + count - in_a).min(255) as u8
            },
            uniform: false,
        },
        0x370 => ImageHandle::Register {
            index: word.bits(24, 8) as u8,
            uniform: false,
        },
        0x36a => ImageHandle::Register {
            index: word.bits(32, 8) as u8,
            uniform: false,
        },
        _ => ImageHandle::Constant {
            bank: word.bits(54, 5) as u8,
            byte: word.bits(40, 14) * 4,
        },
    };
    Some(ImageUse {
        instruction,
        opcode: op,
        handle,
        kind,
        dimension: word.bits(61, 3) as u8,
        comparison: matches!(op, 0xb60 | 0xf60 | 0x361 | 0xb63 | 0xf63) && word.bits(78, 1) != 0,
        access,
    })
}
