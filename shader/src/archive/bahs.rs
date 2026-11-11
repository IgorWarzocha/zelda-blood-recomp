//! BAHS program ownership and macro-variation metadata, not record proximity.
//!
//! A sized binary array is followed by a sized program array. Programs declare
//! their first binary, stage-kind mask and macro choices; each macro Cartesian
//! product selects one complete set of the declared stages. This is also the
//! program/binary ownership boundary documented by shader_split.py's
//! `bahs_variations`, checked here against the declared macro cardinalities.

use std::collections::HashMap;

use super::Error;
use super::container::{span, u32};
use crate::Stage;

pub(super) struct Program {
    pub name: String,
    pub variants: Vec<Vec<usize>>,
}

struct Declaration {
    name: String,
    mask: u32,
    first: usize,
    variants: usize,
}

fn array(data: &[u8], at: usize, limit: usize) -> Result<(usize, usize), Error> {
    let size = u32(data, at)? as usize;
    let count = u32(data, at + 4)? as usize;
    if size < 8 || at.checked_add(size).is_none_or(|end| end > limit) {
        return Err(Error(format!("BAHS array at {at:#x} has invalid size")));
    }
    span(data, at, size)?;
    Ok((at + size, count))
}

fn record(data: &[u8], at: usize, limit: usize, minimum: usize) -> Result<usize, Error> {
    let size = u32(data, at)? as usize;
    if size < minimum || at.checked_add(size).is_none_or(|end| end > limit) {
        return Err(Error(format!("BAHS record at {at:#x} has invalid size")));
    }
    Ok(at + size)
}

fn macro_variants(data: &[u8], at: usize, limit: usize) -> Result<usize, Error> {
    let (end, count) = array(data, at, limit)?;
    if count > (end - at - 8) / 16 {
        return Err(Error("BAHS macro count exceeds its array".into()));
    }
    let mut cursor = at + 8;
    let mut variants = 1usize;
    for _ in 0..count {
        let next = record(data, cursor, end, 16)?;
        let name_len = u32(data, cursor + 4)? as usize;
        let choices = u32(data, cursor + 8)? as usize;
        if name_len == 0 || name_len > next - cursor - 16 || choices == 0 {
            return Err(Error(format!(
                "BAHS macro at {cursor:#x} has invalid choices/name"
            )));
        }
        if span(data, cursor + 16, name_len)?.last() != Some(&0) {
            return Err(Error("BAHS macro name is not terminated".into()));
        }
        variants = variants
            .checked_mul(choices)
            .ok_or_else(|| Error("BAHS macro variation count overflow".into()))?;
        cursor = next;
    }
    if cursor != end {
        return Err(Error("BAHS macro records do not fill their array".into()));
    }
    Ok(variants)
}

fn stage_kind(kind: u32) -> Result<Stage, Error> {
    match kind {
        0 => Ok(Stage::Vertex),
        1 => Ok(Stage::Fragment),
        2 => Ok(Stage::Geometry),
        3 => Ok(Stage::Compute),
        4 => Ok(Stage::Task),
        5 => Ok(Stage::Mesh),
        _ => Err(Error(format!("BAHS unsupported binary stage kind {kind}"))),
    }
}

pub(super) fn programs(
    data: &[u8],
    first_entry: usize,
    pool: usize,
    sources: &HashMap<usize, Stage>,
) -> Result<Vec<Program>, Error> {
    // The first native entry is 16 bytes into the first sized binary record,
    // which itself follows the eight-byte array header. This only locates a
    // candidate: every size, count, source, stage mask and macro product below
    // must validate before it supplies any pairing.
    let array_at = first_entry
        .checked_sub(24)
        .ok_or_else(|| Error("BAHS binary array header precedes file".into()))?;
    let (binary_end, binary_count) = array(data, array_at, pool)?;
    if binary_count == 0 || binary_count > (binary_end - array_at - 8) / 32 {
        return Err(Error("BAHS binary count exceeds its array".into()));
    }
    let mut binaries = Vec::with_capacity(binary_count);
    let mut cursor = array_at + 8;
    for _ in 0..binary_count {
        let next = record(data, cursor, binary_end, 32)?;
        let kind = u32(data, cursor + 4)?;
        let entry = cursor + 16;
        let expected = stage_kind(kind)?;
        if sources.get(&entry) != Some(&expected) {
            return Err(Error(format!(
                "BAHS binary at {entry:#x} lacks its declared {expected:?} source"
            )));
        }
        binaries.push((entry, kind));
        cursor = next;
    }
    if cursor != binary_end {
        return Err(Error("BAHS binary records do not fill their array".into()));
    }

    let (program_end, program_count) = array(data, binary_end, pool)?;
    if program_count == 0 || program_count > (program_end - binary_end - 8) / 16 {
        return Err(Error("BAHS program count exceeds its array".into()));
    }
    let mut declarations = Vec::with_capacity(program_count);
    cursor = binary_end + 8;
    for _ in 0..program_count {
        let next = record(data, cursor, program_end, 16)?;
        let name_len = u32(data, cursor + 4)? as usize;
        let mask = u32(data, cursor + 8)?;
        let first = u32(data, cursor + 12)? as usize;
        if name_len == 0 || name_len > next - cursor - 16 || mask == 0 || mask & !0x3f != 0 {
            return Err(Error(format!(
                "BAHS program at {cursor:#x} has invalid name/stages"
            )));
        }
        let name = span(data, cursor + 16, name_len)?;
        let name = name
            .strip_suffix(&[0])
            .and_then(|s| std::str::from_utf8(s).ok())
            .ok_or_else(|| Error("BAHS program name is not terminated UTF-8".into()))?;
        let macros = cursor + 16 + name_len;
        let variants = macro_variants(data, macros, next)?;
        let mut metadata = array(data, macros, next)?.0;
        // The two remaining sized metadata arrays do not select binaries.
        for _ in 0..2 {
            metadata = array(data, metadata, next)?.0;
        }
        if metadata != next {
            return Err(Error(
                "BAHS program metadata does not fill its record".into(),
            ));
        }
        declarations.push(Declaration {
            name: name.to_owned(),
            mask,
            first,
            variants,
        });
        cursor = next;
    }
    if cursor != program_end || declarations[0].first != 0 {
        return Err(Error("BAHS program array/binary ownership boundary".into()));
    }

    let mut result = Vec::with_capacity(program_count);
    for (index, declaration) in declarations.iter().enumerate() {
        let end = declarations
            .get(index + 1)
            .map_or(binary_count, |p| p.first);
        let kinds = (0u32..6)
            .filter(|kind| declaration.mask & (1 << kind) != 0)
            .collect::<Vec<_>>();
        let expected_count = declaration
            .variants
            .checked_mul(kinds.len())
            .ok_or_else(|| Error("BAHS program binary count overflow".into()))?;
        if end > binary_count || end.checked_sub(declaration.first) != Some(expected_count) {
            return Err(Error(format!(
                "BAHS program {} macro/stage cardinality differs from its binary range",
                declaration.name
            )));
        }
        let mut variants = Vec::with_capacity(declaration.variants);
        for group in binaries[declaration.first..end].chunks_exact(kinds.len()) {
            if group.iter().map(|b| b.1).ne(kinds.iter().copied()) {
                return Err(Error(format!(
                    "BAHS program {} binary kinds differ from its stage mask",
                    declaration.name
                )));
            }
            variants.push(group.iter().map(|b| b.0).collect());
        }
        result.push(Program {
            name: declaration.name.clone(),
            variants,
        });
    }
    Ok(result)
}
