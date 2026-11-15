//! FSHA 9 declared ShaderModel attributes and explicitly referenced BNSH variations.
use super::super::{
    Error, bnsh,
    container::{pointer, span, u32},
};
use super::{Model, read::*};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn parse(data: &[u8]) -> Result<Vec<Model>, Error> {
    header(data, b"FSHA", 9)?;
    let archive = name(data, 0x38)?;
    let models = pointer(data, 0x48)?;
    let names = dictionary(data, pointer(data, 0x50)?)?;
    let count = half(data, 0x78)? as usize;
    if count != names.len() {
        return Err(Error("FSHA model dictionary count".into()));
    }
    span(data, models, count * 0x100)?;
    let mut result = Vec::new();
    let digest = crate::sha256::sha256(data);
    for (i, model_name) in names.into_iter().enumerate() {
        let at = models + i * 0x100;
        if name(data, at)? != model_name {
            return Err(Error("FSHA model dictionary ownership".into()));
        }
        let attrs = pointer(data, at + 0x28)?;
        let attr_names = dictionary(data, pointer(data, at + 0x30)?)?;
        if attr_names.len() != span(data, at + 0xec, 1)?[0] as usize {
            return Err(Error("FSHA attribute dictionary count".into()));
        }
        span(data, attrs, attr_names.len() * 2)?;
        let mut locations = BTreeMap::new();
        let mut seen_locations = BTreeSet::new();
        for (j, attr) in attr_names.into_iter().enumerate() {
            let pair = span(data, attrs + j * 2, 2)?;
            let location = pair[1] as i8;
            if location >= 0 {
                if location >= 32 || !seen_locations.insert(location) {
                    return Err(Error(
                        "FSHA duplicate/out-of-range attribute location".into(),
                    ));
                }
                locations.insert(attr, location as u32);
            }
        }
        let bnsh_base = pointer(data, at + 0xa8)?;
        if span(data, bnsh_base, 8)? != b"BNSH\0\0\0\0" {
            return Err(Error("FSHA model has no declared BNSH".into()));
        }
        let binary = span(data, bnsh_base, u32(data, bnsh_base + 0x1c)? as usize)?;
        let variants = pointer(binary, 0x80)?;
        let variant_count = u32(binary, 0x7c)? as usize;
        span(
            binary,
            variants,
            variant_count
                .checked_mul(0x40)
                .ok_or_else(|| Error("BNSH variant array overflow".into()))?,
        )?;
        let programs = pointer(data, at + 0x88)?;
        let program_count = half(data, at + 0xe8)? as usize;
        span(data, programs, program_count * 0x40)?;
        let mut sources = BTreeSet::new();
        for j in 0..program_count {
            let program = programs + j * 0x40;
            if pointer(data, program + 0x28)? != at {
                return Err(Error("FSHA program/model ownership mismatch".into()));
            }
            let variation = pointer(data, program + 0x20)?
                .checked_sub(bnsh_base)
                .ok_or_else(|| Error("FSHA variation precedes its BNSH".into()))?;
            if variation < variants
                || (variation - variants) % 0x40 != 0
                || (variation - variants) / 0x40 >= variant_count
            {
                return Err(Error(
                    "FSHA program variation not in model BNSH table".into(),
                ));
            }
            let native_program = pointer(binary, variation + 0x10)?;
            if native_program == 0 {
                continue;
            }
            let vertex = pointer(binary, native_program + 8)?;
            if vertex == 0 {
                continue;
            }
            let stage = bnsh::descriptor(binary, vertex, 0)?;
            if crate::ampere::is_native(stage.control) {
                sources.insert(
                    crate::ampere::source_digest(stage.control, stage.code, None)
                        .map_err(|e| Error(format!("FSHA vertex source identity: {e:?}")))?,
                );
            }
        }
        result.push(Model {
            providers: Vec::new(),
            archive: archive.clone(),
            name: model_name,
            locations,
            sources: sources.into_iter().collect(),
            digest,
        });
    }
    Ok(result)
}
