//! Link separately translated NVN vertex/fragment stages. Missing attribute
//! words have the same (0, 0, 0, 1.0f-bits) default as translator patch 0006;
//! Vulkan instead requires matching producer declarations and actual writes.
use super::Error;
use shader::{IoSlot, Locations, ScalarType, Stage, TranslatedShader};
use std::collections::HashMap;

pub(super) fn missing(
    vertex: &TranslatedShader,
    fragment: &TranslatedShader,
) -> Result<u32, Error> {
    if vertex.stage != Stage::Vertex || fragment.stage != Stage::Fragment {
        return Err(Error::Argument);
    }
    let missing = fragment.inputs.mask & !vertex.outputs.mask;
    for location in 0..32 {
        if fragment.inputs.mask & (1 << location) == 0 {
            continue;
        }
        let input = fragment.inputs.slots[location];
        if missing & (1 << location) != 0 {
            if input.scalar_bits != 32 || input.packed != 0 || !(1..=4).contains(&input.comps) {
                return Err(Error::Unsupported(format!(
                    "NVN unwritten varying at location {location} needs an unpacked 32-bit scalar/vector, got {input:?}"
                )));
            }
        } else {
            let output = vertex.outputs.slots[location];
            if output.scalar != input.scalar
                || output.comps < input.comps
                || output.packed != 0
                || input.packed != 0
                || (output.scalar_bits != 0
                    && input.scalar_bits != 0
                    && output.scalar_bits != input.scalar_bits)
            {
                return Err(Error::Unsupported(format!(
                    "NVN written varying interface at location {location}: vertex={output:?} fragment={input:?}"
                )));
            }
        }
    }
    Ok(missing)
}

fn instruction(out: &mut Vec<u32>, opcode: u32, operands: &[u32]) {
    out.push(((operands.len() as u32 + 1) << 16) | opcode);
    out.extend_from_slice(operands);
}

fn allocate(bound: &mut u32) -> Result<u32, Error> {
    let id = *bound;
    *bound = (*bound).checked_add(1).ok_or(Error::Argument)?;
    Ok(id)
}

struct Declarations {
    bound: u32,
    words: Vec<u32>,
    scalar: [u32; 3],
    vectors: HashMap<(u32, u32), u32>,
    pointers: HashMap<u32, u32>,
    constants: HashMap<(u32, u32), u32>,
    defaults: HashMap<u32, u32>,
}

impl Declarations {
    fn constant(&mut self, scalar: u32, bits: u32) -> Result<u32, Error> {
        if let Some(&id) = self.constants.get(&(scalar, bits)) {
            return Ok(id);
        }
        let id = allocate(&mut self.bound)?;
        instruction(&mut self.words, 43, &[scalar, id, bits]);
        self.constants.insert((scalar, bits), id);
        Ok(id)
    }

    fn output(&mut self, slot: IoSlot) -> Result<(u32, u32), Error> {
        let scalar_index = match slot.scalar {
            ScalarType::Float => 0,
            ScalarType::Sint => 1,
            ScalarType::Uint => 2,
        };
        if self.scalar[scalar_index] == 0 {
            let id = allocate(&mut self.bound)?;
            if scalar_index == 0 {
                instruction(&mut self.words, 22, &[id, 32]);
            } else {
                instruction(&mut self.words, 21, &[id, 32, u32::from(scalar_index == 1)]);
            }
            self.scalar[scalar_index] = id;
        }
        let scalar = self.scalar[scalar_index];
        let count = u32::from(slot.comps);
        let ty = if count == 1 {
            scalar
        } else if let Some(&ty) = self.vectors.get(&(scalar, count)) {
            ty
        } else {
            let ty = allocate(&mut self.bound)?;
            instruction(&mut self.words, 23, &[ty, scalar, count]);
            self.vectors.insert((scalar, count), ty);
            ty
        };
        let pointer = if let Some(&pointer) = self.pointers.get(&ty) {
            pointer
        } else {
            let pointer = allocate(&mut self.bound)?;
            instruction(&mut self.words, 32, &[pointer, 3, ty]);
            self.pointers.insert(ty, pointer);
            pointer
        };
        let default = if let Some(&default) = self.defaults.get(&ty) {
            default
        } else {
            let zero = self.constant(scalar, 0)?;
            let default = if count == 1 {
                zero
            } else {
                let mut operands = vec![ty, allocate(&mut self.bound)?];
                operands.extend(std::iter::repeat_n(zero, count as usize));
                if count == 4 {
                    // Attribute memory is untyped: integer w gets the bits of
                    // float 1.0, not the integer value 1.
                    operands[5] = self.constant(scalar, 0x3f80_0000)?;
                }
                instruction(&mut self.words, 44, &operands);
                operands[1]
            };
            self.defaults.insert(ty, default);
            default
        };
        let variable = allocate(&mut self.bound)?;
        instruction(&mut self.words, 59, &[pointer, variable, 3]);
        Ok((variable, default))
    }
}

pub(super) fn lower(words: &[u32], missing: u32, inputs: &Locations) -> Result<Vec<u32>, Error> {
    if missing == 0 {
        return Ok(words.to_vec());
    }
    if words.len() < 5 || words[0] != 0x0723_0203 || words[3] == 0 {
        return Err(Error::Argument);
    }
    let mut instructions = Vec::new();
    let mut at = 5;
    while at < words.len() {
        let size = (words[at] >> 16) as usize;
        if size == 0 || size > words.len() - at {
            return Err(Error::Argument);
        }
        instructions.push(&words[at..at + size]);
        at += size;
    }
    let mut declarations = Declarations {
        bound: words[3],
        words: Vec::new(),
        scalar: [0; 3],
        vectors: HashMap::new(),
        pointers: HashMap::new(),
        constants: HashMap::new(),
        defaults: HashMap::new(),
    };
    let mut entry = None;
    let mut first_type = None;
    let mut first_function = None;
    for (index, &inst) in instructions.iter().enumerate() {
        let opcode = inst[0] & 0xffff;
        match opcode {
            15 => {
                if entry.is_some() || inst.len() < 5 || inst[1] != 0 {
                    return Err(Error::Unsupported(
                        "NVN varying lowering requires one vertex entry point".into(),
                    ));
                }
                entry = Some((index, inst[2]));
            }
            19..=39 => {
                first_type.get_or_insert(index);
            }
            54 => {
                first_function.get_or_insert(index);
                break;
            }
            _ => {}
        }
        match opcode {
            21 if inst.len() == 4 && inst[2] == 32 && inst[3] <= 1 => {
                declarations.scalar[if inst[3] == 1 { 1 } else { 2 }] = inst[1];
            }
            22 if inst.len() == 3 && inst[2] == 32 => {
                declarations.scalar[0] = inst[1];
            }
            23 if inst.len() == 4 => {
                declarations.vectors.insert((inst[2], inst[3]), inst[1]);
            }
            32 if inst.len() == 4 && inst[2] == 3 => {
                declarations.pointers.insert(inst[3], inst[1]);
            }
            43 if inst.len() == 4 => {
                declarations.constants.insert((inst[1], inst[3]), inst[2]);
            }
            _ => {}
        }
    }
    let (entry_index, main) = entry.ok_or(Error::Argument)?;
    let first_type = first_type.ok_or(Error::Argument)?;
    let first_function = first_function.ok_or(Error::Argument)?;
    if entry_index >= first_type || first_type >= first_function {
        return Err(Error::Argument);
    }
    let mut annotations = Vec::new();
    let mut variables = Vec::new();
    let mut stores = Vec::new();
    for location in 0..32 {
        if missing & (1 << location) == 0 {
            continue;
        }
        let slot = inputs.slots[location];
        if slot.scalar_bits != 32 || slot.packed != 0 || !(1..=4).contains(&slot.comps) {
            return Err(Error::Unsupported("NVN unwritten varying type".into()));
        }
        let (variable, default) = declarations.output(slot)?;
        instruction(&mut annotations, 71, &[variable, 30, location as u32]);
        instruction(&mut stores, 62, &[variable, default]);
        variables.push(variable);
    }
    let mut out = words[..5].to_vec();
    out[3] = declarations.bound;
    let mut in_main = false;
    let mut returns = 0;
    for (index, &inst) in instructions.iter().enumerate() {
        if index == first_type {
            out.extend_from_slice(&annotations);
        }
        if index == first_function {
            out.extend_from_slice(&declarations.words);
        }
        let opcode = inst[0] & 0xffff;
        if opcode == 54 {
            in_main = inst.get(2) == Some(&main);
        } else if opcode == 56 {
            in_main = false;
        } else if in_main && opcode == 253 {
            // These variables did not exist in the producer, so no earlier
            // operation can read them. Every normal exit exports the default.
            out.extend_from_slice(&stores);
            returns += 1;
        }
        if index == entry_index {
            let size = inst
                .len()
                .checked_add(variables.len())
                .filter(|&n| n <= u16::MAX as usize)
                .ok_or(Error::Argument)?;
            out.push((size as u32) << 16 | 15);
            out.extend_from_slice(&inst[1..]);
            out.extend_from_slice(&variables);
        } else {
            out.extend_from_slice(inst);
        }
    }
    if returns == 0 {
        return Err(Error::Unsupported(
            "NVN vertex entry has no normal return for varying defaults".into(),
        ));
    }
    Ok(out)
}
