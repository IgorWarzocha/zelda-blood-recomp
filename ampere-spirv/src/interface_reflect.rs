//! Reflect the interface actually emitted, not every host-available binding.
use std::collections::BTreeMap;

use crate::{
    Error,
    interface::{FmaFeatures, FmaTypes, Io, MeshOutput, Scalar},
};

pub(crate) struct Reflected {
    pub inputs: Vec<Io>,
    pub outputs: Vec<Io>,
    pub writes_shading_rate: bool,
    pub cooperative_matrix: bool,
    pub vulkan_memory_model: bool,
    pub preserved_float16: bool,
    pub denorm_flush_32: bool,
    pub shader_fma: FmaFeatures,
    pub mesh_output: Option<MeshOutput>,
}

#[derive(Clone, Copy)]
enum Type {
    Scalar(Scalar),
    Vector(u32, u32),
    Element(u32),
}

#[derive(Default)]
struct Decorations {
    location: Option<u32>,
    component: u32,
    builtin: Option<u32>,
    flat: bool,
    per_primitive: bool,
}

pub(crate) fn reflect(words: &[u32]) -> Result<Reflected, Error> {
    if words.len() < 5 {
        return Err(Error::Code);
    }
    let mut types = BTreeMap::new();
    let mut variables = Vec::new();
    let mut decorations: BTreeMap<u32, Decorations> = BTreeMap::new();
    let mut fma_types = FmaTypes::default();
    let mut shader_fma = FmaFeatures::default();
    let mut cooperative_matrix = false;
    let mut vulkan_memory_model = false;
    let mut preserved_float16 = false;
    let mut denorm_flush_32 = false;
    let mut mesh_output = None;
    let mut at = 5;
    while at < words.len() {
        let count = (words[at] >> 16) as usize;
        if count == 0 || at + count > words.len() {
            return Err(Error::Code);
        }
        let args = &words[at + 1..at + count];
        let opcode = words[at] & 0xffff;
        match opcode {
            21 if args.len() >= 3 => {
                types.insert(
                    args[0],
                    Type::Scalar(if args[2] == 0 {
                        Scalar::Uint
                    } else {
                        Scalar::Sint
                    }),
                );
            }
            22 if args.len() >= 2 => {
                types.insert(args[0], Type::Scalar(Scalar::Float));
            }
            23 if args.len() >= 3 => {
                types.insert(args[0], Type::Vector(args[1], args[2]));
            }
            28 | 29 if args.len() >= 2 => {
                types.insert(args[0], Type::Element(args[1]));
            }
            32 if args.len() >= 3 => {
                types.insert(args[0], Type::Element(args[2]));
            }
            59 if args.len() >= 3 && matches!(args[2], 1 | 3) => {
                variables.push((args[1], args[0], args[2]));
            }
            71 if args.len() >= 2 => {
                let entry = decorations.entry(args[0]).or_default();
                match args[1] {
                    30 => entry.location = args.get(2).copied(),
                    31 => entry.component = *args.get(2).ok_or(Error::Code)?,
                    11 => entry.builtin = args.get(2).copied(),
                    14 => entry.flat = true,
                    5271 => entry.per_primitive = true,
                    _ => {}
                }
            }
            _ => {}
        }
        shader_fma = shader_fma.union(
            fma_types
                .instruction(&words[at..at + count])
                .map_err(|_| Error::Code)?,
        );
        if opcode == 17 {
            match args.first().copied() {
                Some(6022) => cooperative_matrix = true,
                Some(5345) => vulkan_memory_model = true,
                Some(4464) => preserved_float16 = true,
                Some(4465) => denorm_flush_32 = true,
                _ => {}
            }
        }
        // OpExecutionMode. The same three modes the mesh emitter writes.
        if mesh_output.is_none() && opcode == 16 {
            mesh_output = match args.get(1) {
                Some(27) => Some(MeshOutput::Points),
                Some(5269) => Some(MeshOutput::Lines),
                Some(5298) => Some(MeshOutput::Triangles),
                _ => None,
            };
        }
        at += count;
    }
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    let mut shading_rate = false;
    for (variable, mut ty, storage) in variables {
        let Some(decoration) = decorations.get(&variable) else {
            continue;
        };
        shading_rate |= storage == 3 && decoration.builtin == Some(4432);
        let Some(location) = decoration.location else {
            continue;
        };
        let mut components = 1;
        let scalar = loop {
            match types.get(&ty).ok_or(Error::Code)? {
                Type::Scalar(scalar) => break *scalar,
                Type::Element(element) => ty = *element,
                Type::Vector(element, count) => {
                    components = *count;
                    ty = *element;
                }
            }
        };
        let out = if storage == 1 {
            &mut inputs
        } else {
            &mut outputs
        };
        for component in decoration.component..decoration.component + components {
            out.push(Io {
                location: location + component / 4,
                component: (component % 4) as u8,
                scalar,
                flat: decoration.flat,
                per_primitive: decoration.per_primitive,
            });
        }
    }
    inputs.sort_unstable_by_key(|io| (io.location, io.component));
    outputs.sort_unstable_by_key(|io| (io.location, io.component));
    Ok(Reflected {
        inputs,
        outputs,
        writes_shading_rate: shading_rate,
        cooperative_matrix,
        vulkan_memory_model,
        preserved_float16,
        denorm_flush_32,
        shader_fma,
        mesh_output,
    })
}
