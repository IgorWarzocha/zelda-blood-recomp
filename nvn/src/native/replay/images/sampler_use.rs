//! A combined descriptor's sampler is immaterial only with per-binding proof.
use super::{Error, Executor, v};
use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Usage {
    cache: RefCell<HashMap<(shader::CacheKey, u16, u16), bool>>,
    sampler: [Option<u64>; 2],
}

impl Executor {
    pub(in crate::native::replay) fn sampler_is_unused(
        &self,
        shader: &shader::TranslatedShader,
        resource: &shader::Resource,
    ) -> bool {
        if resource.count != 1
            || resource.separate
            || resource.native_table != 0
            || !resource.native_word_code.is_empty()
        {
            return false;
        }
        let key = (shader.cache_key, resource.set, resource.binding);
        if let Some(&unused) = self.images.sampler_use.cache.borrow().get(&key) {
            return unused;
        }
        let unused = prove_unused(
            &shader.spirv,
            u32::from(resource.set),
            u32::from(resource.binding),
        );
        self.images
            .sampler_use
            .cache
            .borrow_mut()
            .insert(key, unused);
        if unused {
            eprintln!(
                "nvn: SPIR-V proves sampler independent: key={:?}, set={}, binding={} (only image extraction/fetch/query)",
                shader.cache_key, resource.set, resource.binding
            );
        }
        unused
    }

    pub(in crate::native::replay) fn unused_sampler(
        &mut self,
        comparison: bool,
    ) -> Result<u64, Error> {
        let index = usize::from(comparison);
        if let Some(id) = self.images.sampler_use.sampler[index] {
            return Ok(id);
        }
        let id = self.id()?;
        // No guest parameter or pixel is substituted: the proved instruction
        // paths never read this object, or use a native null image whose result
        // cannot depend on it. Keep comparison mode consistent with shader type.
        let spec = v::SamplerCreateInfo::default()
            .max_anisotropy(1.0)
            .compare_enable(comparison)
            .compare_op(v::CompareOp::ALWAYS);
        self.gpu
            .create_sampler(id, &spec)
            .map_err(Error::Renderer)?;
        self.images.sampler_use.sampler[index] = Some(id);
        Ok(id)
    }
}

/// Deliberately conservative: direct, non-array UniformConstant loads only.
/// Any unrecognised def-use path requires a real registered guest sampler.
fn prove_unused(words: &[u32], set: u32, binding: u32) -> bool {
    if words.len() < 5 || words[0] != 0x0723_0203 {
        return false;
    }
    let mut instructions = Vec::new();
    let mut at = 5;
    while at < words.len() {
        let count = (words[at] >> 16) as usize;
        if count == 0 || count > words.len() - at {
            return false;
        }
        instructions.push(&words[at..at + count]);
        at += count;
    }
    let opcode = |i: &[u32]| i[0] & 0xffff;
    let mut sets = HashMap::new();
    let mut bindings = HashMap::new();
    for i in &instructions {
        if opcode(i) == 71 && i.len() == 4 {
            match i[2] {
                33 => {
                    bindings.insert(i[1], i[3]);
                }
                34 => {
                    sets.insert(i[1], i[3]);
                }
                _ => {}
            }
        }
    }
    let variables: Vec<_> = instructions
        .iter()
        .filter(|i| {
            opcode(i) == 59
                && i.len() >= 4
                && i[3] == 0
                && sets.get(&i[2]) == Some(&set)
                && bindings.get(&i[2]) == Some(&binding)
        })
        .collect();
    let [variable] = variables.as_slice() else {
        return false;
    };
    let pointer = variable[1];
    let Some(pointer) = instructions
        .iter()
        .find(|i| opcode(i) == 32 && i.len() == 4 && i[1] == pointer && i[2] == 0)
    else {
        return false;
    };
    if !instructions
        .iter()
        .any(|i| opcode(i) == 27 && i.len() == 3 && i[1] == pointer[3])
    {
        return false;
    }
    let mut functions = Vec::new();
    let mut inside = false;
    for i in &instructions {
        if opcode(i) == 54 {
            inside = true;
        }
        if inside {
            functions.push(*i);
        }
        if opcode(i) == 56 {
            inside = false;
        }
    }
    let mut loads = Vec::new();
    for i in &functions {
        if !references(i, variable[2]) {
            continue;
        }
        if opcode(i) != 61 || i.len() != 4 || i[3] != variable[2] {
            return false;
        }
        loads.push(i[2]);
    }
    if loads.is_empty() {
        return false;
    }
    for loaded in loads {
        let mut images = Vec::new();
        for i in &functions {
            if opcode(i) == 61 && i.len() >= 3 && i[2] == loaded {
                continue;
            }
            if !references(i, loaded) {
                continue;
            }
            if opcode(i) != 100 || i.len() != 4 || i[3] != loaded {
                return false;
            }
            images.push(i[2]);
        }
        if images.is_empty() {
            return false;
        }
        for image in images {
            let mut used = false;
            for i in &functions {
                if opcode(i) == 100 && i.len() == 4 && i[2] == image {
                    continue;
                }
                if !references(i, image) {
                    continue;
                }
                // OpImageFetch and sampler-independent image queries. In
                // particular OpImageQueryLod (105) DOES consume a sampler.
                if !matches!(opcode(i), 95 | 101..=104 | 106 | 107)
                    || i.len() < 4
                    || i[3] != image
                    || i[4..].contains(&image)
                {
                    return false;
                }
                used = true;
            }
            if !used {
                return false;
            }
        }
    }
    true
}

fn references(instruction: &[u32], id: u32) -> bool {
    match instruction[0] & 0xffff {
        // Source coordinates and extended-instruction numbers are literals,
        // not SSA operands. Never confuse such numbers with pointer uses.
        8 | 317 => false,
        12 if instruction.len() >= 5 => {
            instruction[1..4].contains(&id) || instruction[5..].contains(&id)
        }
        _ => instruction[1..].contains(&id),
    }
}
