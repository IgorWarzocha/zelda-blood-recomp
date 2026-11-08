//! SPIR-V reflection for the FSR pass bindings. Names come from `OpName`.

use ash::vk;

#[derive(Clone, Debug)]
pub struct Binding {
    pub binding: u32,
    pub kind: vk::DescriptorType,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct Reflection {
    pub entry: String,
    pub local_size: [u32; 3],
    pub bindings: Vec<Binding>,
    pub matrices: bool,
}

pub fn reflect(words: &[u32]) -> Result<Reflection, String> {
    if words.len() < 5 || words[0] != 0x0723_0203 {
        return Err("not SPIR-V".into());
    }
    let mut out = Reflection {
        entry: "main".into(),
        local_size: [1, 1, 1],
        bindings: Vec::new(),
        matrices: false,
    };
    let mut names = std::collections::BTreeMap::<u32, String>::new();
    let mut binding_of = std::collections::BTreeMap::<u32, u32>::new();
    let mut types = std::collections::BTreeMap::<u32, Type>::new();
    let mut vars = Vec::<Var>::new();
    let mut index = 5usize;
    while index < words.len() {
        let count = (words[index] >> 16) as usize;
        let op = words[index] & 0xffff;
        if count == 0 || index + count > words.len() {
            return Err("malformed SPIR-V".into());
        }
        let instruction = &words[index..index + count];
        if instruction.len() < minimum(op) {
            return Err("truncated SPIR-V reflection instruction".into());
        }
        match op {
            17 => out.matrices |= instruction[1] == 6022,
            5 => {
                names.insert(instruction[1], string_at(instruction, 2));
            }
            15 => out.entry = string_at(instruction, 3),
            16 if instruction.len() >= 6 && instruction[2] == 17 => {
                out.local_size = [instruction[3], instruction[4], instruction[5]];
            }
            25 if instruction.len() >= 8 => {
                types.insert(
                    instruction[1],
                    Type {
                        op,
                        b: instruction[3],
                        c: instruction[7],
                    },
                );
            }
            26 => {
                types.insert(instruction[1], Type { op, b: 0, c: 0 });
            }
            30 => {
                types.insert(instruction[1], Type { op, b: 0, c: 0 });
            }
            32 if instruction.len() >= 4 => {
                types.insert(
                    instruction[1],
                    Type {
                        op,
                        b: instruction[3],
                        c: 0,
                    },
                );
            }
            59 if instruction.len() >= 4 => vars.push(Var {
                id: instruction[2],
                ty: instruction[1],
                storage: instruction[3],
            }),
            71 if instruction.len() >= 4 && instruction[2] == 33 => {
                binding_of.insert(instruction[1], instruction[3]);
            }
            _ => {}
        }
        index += count;
    }
    for var in vars {
        let Some(slot) = binding_of.get(&var.id).copied() else {
            continue;
        };
        if out.bindings.iter().any(|binding| binding.binding == slot) {
            continue;
        }
        let Some(pointer) = types.get(&var.ty) else {
            continue;
        };
        let pointee = types
            .get(&pointer.b)
            .copied()
            .unwrap_or(Type { op: 0, b: 0, c: 0 });
        let Some(kind) = descriptor(var.storage, pointee) else {
            continue;
        };
        let mut name = names.get(&var.id).cloned().unwrap_or_default();
        if let Some(stripped) = name.strip_suffix("_1") {
            if stripped.len() + 2 == name.len() {
                name = stripped.to_string();
            }
        }
        out.bindings.push(Binding {
            binding: slot,
            kind,
            name,
        });
    }
    Ok(out)
}

#[derive(Clone, Copy)]
struct Type {
    op: u32,
    b: u32,
    c: u32,
}

struct Var {
    id: u32,
    ty: u32,
    storage: u32,
}

fn descriptor(storage: u32, pointee: Type) -> Option<vk::DescriptorType> {
    if storage == 2 {
        return Some(vk::DescriptorType::UNIFORM_BUFFER);
    }
    if storage == 12 {
        return Some(vk::DescriptorType::STORAGE_BUFFER);
    }
    if pointee.op == 26 {
        return Some(vk::DescriptorType::SAMPLER);
    }
    if pointee.op == 25 {
        let buffer = pointee.b == 5;
        if pointee.c == 2 {
            return Some(if buffer {
                vk::DescriptorType::STORAGE_TEXEL_BUFFER
            } else {
                vk::DescriptorType::STORAGE_IMAGE
            });
        }
        return Some(if buffer {
            vk::DescriptorType::UNIFORM_TEXEL_BUFFER
        } else {
            vk::DescriptorType::SAMPLED_IMAGE
        });
    }
    None
}

fn minimum(op: u32) -> usize {
    match op {
        17 | 26 | 30 => 2,
        5 | 16 | 71 => 3,
        15 | 32 | 59 => 4,
        25 => 9,
        _ => 1,
    }
}

fn string_at(words: &[u32], start: usize) -> String {
    let mut text = String::new();
    for word in &words[start..] {
        for shift in 0..4 {
            let byte = (word >> (8 * shift)) as u8;
            if byte == 0 {
                return text;
            }
            text.push(byte as char);
        }
    }
    text
}
