//! FSHA 9 declared ShaderModel attributes and explicitly referenced BNSH variations.
use super::super::{
    Error, bnsh,
    container::{pointer, span, u32},
};
use super::{Model, read::*};
use std::collections::{BTreeMap, BTreeSet};

fn models(data: &[u8]) -> Result<(usize, Vec<String>), Error> {
    header(data, b"FSHA", 9)?;
    let models = pointer(data, 0x48)?;
    let names = dictionary(data, pointer(data, 0x50)?)?;
    let count = half(data, 0x78)? as usize;
    if count != names.len() {
        return Err(Error("FSHA model dictionary count".into()));
    }
    span(data, models, count * 0x100)?;
    Ok((models, names))
}

fn model_record(data: &[u8], at: usize, expected: &str) -> Result<(), Error> {
    if name(data, at)? != expected {
        return Err(Error("FSHA model dictionary ownership".into()));
    }
    Ok(())
}

struct Programs<'a> {
    data: &'a [u8],
    at: usize,
    binary: &'a [u8],
    bnsh_offset: usize,
    variants: usize,
    variant_count: usize,
    programs: usize,
    count: usize,
}

impl<'a> Programs<'a> {
    fn read(data: &'a [u8], at: usize) -> Result<Self, Error> {
        let bnsh_offset = pointer(data, at + 0xa8)?;
        if span(data, bnsh_offset, 8)? != b"BNSH\0\0\0\0" {
            return Err(Error("FSHA model has no declared BNSH".into()));
        }
        let binary = span(data, bnsh_offset, u32(data, bnsh_offset + 0x1c)? as usize)?;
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
        let count = half(data, at + 0xe8)? as usize;
        span(data, programs, count * 0x40)?;
        Ok(Self {
            data,
            at,
            binary,
            bnsh_offset,
            variants,
            variant_count,
            programs,
            count,
        })
    }

    fn variation(&self, j: usize) -> Result<usize, Error> {
        let program = self.programs + j * 0x40;
        if pointer(self.data, program + 0x28)? != self.at {
            return Err(Error("FSHA program/model ownership mismatch".into()));
        }
        let variation = pointer(self.data, program + 0x20)?
            .checked_sub(self.bnsh_offset)
            .ok_or_else(|| Error("FSHA variation precedes its BNSH".into()))?;
        if variation < self.variants
            || (variation - self.variants) % 0x40 != 0
            || (variation - self.variants) / 0x40 >= self.variant_count
        {
            return Err(Error(
                "FSHA program variation not in model BNSH table".into(),
            ));
        }
        Ok(variation)
    }
}

pub(super) fn parse(data: &[u8]) -> Result<Vec<Model>, Error> {
    let (models, names) = models(data)?;
    let archive = name(data, 0x38)?;
    let mut result = Vec::new();
    let digest = crate::sha256::sha256(data);
    for (i, model_name) in names.into_iter().enumerate() {
        let at = models + i * 0x100;
        model_record(data, at, &model_name)?;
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
        let programs = Programs::read(data, at)?;
        let binary = programs.binary;
        let mut sources = BTreeSet::new();
        for j in 0..programs.count {
            let variation = programs.variation(j)?;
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelShadowAssignment {
    DepthShadow,
    ZOnly,
}

/// A shader-model-owned key and BNSH variation, not a selected material draw.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelShadowVariation {
    pub model: String,
    pub bnsh_offset: usize,
    pub variation: usize,
    pub assignment: ModelShadowAssignment,
    pub pass: u8,
    pub color_buffer: bool,
}

/// Enumerate the declared Model archive variants used by the depth-shadow
/// assignment and its Z-only fallback. Takes the decoded FSHA bytes already
/// owned by discovery; format, bindings and executables are separate facts.
pub fn model_shadow_variations(data: &[u8]) -> Result<Vec<ModelShadowVariation>, Error> {
    let (models, names) = models(data)?;
    if name(data, 0x38)? != "Model" {
        return Err(Error("depth-shadow variants require the Model FSHA".into()));
    }
    let mut result = Vec::new();
    for (index, model) in names.into_iter().enumerate() {
        let at = models + index * 0x100;
        model_record(data, at, &model)?;
        let programs = Programs::read(data, at)?;
        let lengths = span(data, at + 0xea, 2)?;
        let static_words = usize::from(lengths[0]);
        let words = static_words + usize::from(lengths[1]);
        let assign = OptionKey::read(data, at, true, static_words..words, "gsys_assign_type")?;
        let pass = OptionKey::read(data, at, false, 0..static_words, "gsys_pass")?;
        let color = OptionKey::read(data, at, false, 0..static_words, "gsys_enable_color_buffer")?;
        let keys = span(data, pointer(data, at + 0x90)?, programs.count * words * 4)?;
        for (program, key) in keys.chunks_exact(words * 4).enumerate() {
            let assignment = match assign.value(key)? {
                "gsys_assign_depthshadow" => ModelShadowAssignment::DepthShadow,
                "gsys_assign_zonly" => ModelShadowAssignment::ZOnly,
                _ => continue,
            };
            let variation = programs.variation(program)?;
            let pass = pass
                .value(key)?
                .parse::<u8>()
                .map_err(|_| Error("invalid FSHA gsys_pass choice".into()))?;
            let color_buffer = match color.value(key)? {
                "0" => false,
                "1" => true,
                _ => return Err(Error("invalid FSHA color-buffer choice".into())),
            };
            result.push(ModelShadowVariation {
                model: model.clone(),
                bnsh_offset: programs.bnsh_offset,
                variation: (variation - programs.variants) / 0x40,
                assignment,
                pass,
                color_buffer,
            });
        }
    }
    Ok(result)
}

struct OptionKey {
    word: usize,
    shift: u8,
    mask: u32,
    choices: Vec<String>,
}

impl OptionKey {
    fn read(
        data: &[u8],
        model: usize,
        dynamic: bool,
        words: std::ops::Range<usize>,
        option: &str,
    ) -> Result<Self, Error> {
        let (records, count) = if dynamic { (0x18, 0xe6) } else { (0x08, 0xe4) };
        let names = dictionary(data, pointer(data, model + records + 8)?)?;
        if names.len() != usize::from(half(data, model + count)?) {
            return Err(Error("FSHA option dictionary count".into()));
        }
        let records = pointer(data, model + records)?;
        span(data, records, names.len() * 0x28)?;
        let index = names
            .iter()
            .position(|name| name == option)
            .ok_or_else(|| Error(format!("FSHA missing option {option}")))?;
        let at = records + index * 0x28;
        if name(data, at)? != option {
            return Err(Error(format!("FSHA option dictionary owner: {option}")));
        }
        let choices = dictionary(data, pointer(data, at + 8)?)?;
        let position = span(data, at + 0x24, 2)?;
        let word = usize::from(position[0]);
        let shift = position[1];
        let mask = u32(data, at + 0x20)?;
        let field = mask.checked_shr(u32::from(shift)).unwrap_or(0);
        if !words.contains(&word)
            || mask.trailing_zeros() != u32::from(shift)
            || field == 0
            || field & field.wrapping_add(1) != 0
            || choices.is_empty()
            || choices.len() != usize::from(half(data, at + 0x18)?)
            || choices.len() - 1 > field as usize
        {
            return Err(Error(format!("invalid FSHA option packing: {option}")));
        }
        Ok(Self {
            word,
            shift,
            mask,
            choices,
        })
    }

    fn value<'a>(&'a self, key: &[u8]) -> Result<&'a str, Error> {
        let field = (u32(key, self.word * 4)? & self.mask) >> self.shift;
        self.choices
            .get(field as usize)
            .map(String::as_str)
            .ok_or_else(|| Error("FSHA program key references unknown option choice".into()))
    }
}
