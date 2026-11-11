//! Reflect the interface actually emitted, not every host-available binding.
use std::collections::BTreeMap;

use crate::{
    Error,
    interface::{Io, Scalar},
};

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

pub(crate) fn reflect(words: &[u32]) -> Result<(Vec<Io>, Vec<Io>, bool), Error> {
    if words.len() < 5 {
        return Err(Error::Code);
    }
    let mut types = BTreeMap::new();
    let mut variables = Vec::new();
    let mut decorations: BTreeMap<u32, Decorations> = BTreeMap::new();
    let mut at = 5;
    while at < words.len() {
        let count = (words[at] >> 16) as usize;
        if count == 0 || at + count > words.len() {
            return Err(Error::Code);
        }
        let args = &words[at + 1..at + count];
        match words[at] & 0xffff {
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
    Ok((inputs, outputs, shading_rate))
}
