//! Interface and feature receipts carried by the instructions actually emitted.
use std::collections::HashMap;

use rspirv2::core::operands::{BuiltIn, Capability, Decoration, ExecutionMode, StorageClass};

use crate::{
    Error,
    interface::{FmaFeatures, Io, MeshOutput, Scalar},
};

#[derive(Default)]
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
pub(crate) enum Type {
    Scalar(Scalar, u32),
    Vector(u32, u32),
    Element(u32),
}

struct DeclaredType {
    shape: Type,
    fma: Option<FmaFeatures>,
}

#[derive(Default)]
struct Decorations {
    location: Option<u32>,
    component: u32,
    builtin: Option<BuiltIn>,
    flat: bool,
    per_primitive: bool,
}

#[derive(Default)]
pub(crate) struct Reflection {
    types: HashMap<u32, DeclaredType>,
    variables: Vec<(u32, u32, StorageClass)>,
    decorations: HashMap<u32, Decorations>,
    result: Reflected,
    bad_literal: bool,
}

impl Reflection {
    pub(crate) fn define(&mut self, id: u32, ty: Type) {
        let fma = match ty {
            Type::Scalar(Scalar::Float, 16) => Some(FmaFeatures {
                float16: true,
                float32: false,
            }),
            Type::Scalar(Scalar::Float, 32) => Some(FmaFeatures {
                float16: false,
                float32: true,
            }),
            Type::Vector(element, _) => self.fma_width(element),
            _ => None,
        };
        self.types.insert(id, DeclaredType { shape: ty, fma });
    }

    pub(crate) fn check_literal(&mut self, ty: u32, wide: bool) {
        // A context-dependent literal has the declared scalar's word width.
        // Preserve the previous parser's one-word default for untracked types.
        let fits = match self.types.get(&ty).map(|ty| ty.shape) {
            Some(Type::Scalar(Scalar::Float, 8)) => false,
            Some(Type::Scalar(_, 8 | 16 | 32)) => !wide,
            Some(Type::Scalar(_, 64)) => wide,
            Some(Type::Scalar(_, _)) => false,
            _ => !wide,
        };
        self.bad_literal |= !fits;
    }

    pub(crate) fn fma_width(&self, ty: u32) -> Option<FmaFeatures> {
        self.types.get(&ty)?.fma
    }

    pub(crate) fn emitted_fma(&mut self, widths: FmaFeatures) {
        self.result.shader_fma = self.result.shader_fma.union(widths);
    }

    pub(crate) fn variable(&mut self, id: u32, ty: u32, storage: StorageClass) {
        if matches!(storage, StorageClass::Input | StorageClass::Output) {
            self.variables.push((id, ty, storage));
        }
    }

    pub(crate) fn decorate(&mut self, target: u32, decoration: &Decoration) {
        match *decoration {
            Decoration::Location(location) => {
                self.decorations.entry(target).or_default().location = Some(location.0);
            }
            Decoration::Component(component) => {
                self.decorations.entry(target).or_default().component = component.0;
            }
            Decoration::BuiltIn(builtin) => {
                self.decorations.entry(target).or_default().builtin = Some(builtin);
            }
            Decoration::Flat => self.decorations.entry(target).or_default().flat = true,
            Decoration::PerPrimitiveEXT => {
                self.decorations.entry(target).or_default().per_primitive = true;
            }
            _ => {}
        }
    }

    pub(crate) fn capability(&mut self, capability: Capability) {
        match capability {
            Capability::CooperativeMatrixKHR => self.result.cooperative_matrix = true,
            Capability::VulkanMemoryModel => self.result.vulkan_memory_model = true,
            Capability::DenormPreserve => self.result.preserved_float16 = true,
            Capability::DenormFlushToZero => self.result.denorm_flush_32 = true,
            _ => {}
        }
    }

    pub(crate) fn execution_mode(&mut self, mode: &ExecutionMode) {
        if self.result.mesh_output.is_none() {
            self.result.mesh_output = match mode {
                ExecutionMode::OutputPoints => Some(MeshOutput::Points),
                ExecutionMode::OutputLinesEXT => Some(MeshOutput::Lines),
                ExecutionMode::OutputTrianglesEXT => Some(MeshOutput::Triangles),
                _ => None,
            };
        }
    }

    pub(crate) fn finish(mut self) -> Result<Reflected, Error> {
        if self.bad_literal {
            return Err(Error::Code);
        }
        for (variable, mut ty, storage) in self.variables {
            let Some(decoration) = self.decorations.get(&variable) else {
                continue;
            };
            self.result.writes_shading_rate |= storage == StorageClass::Output
                && decoration.builtin == Some(BuiltIn::PrimitiveShadingRateKHR);
            let Some(location) = decoration.location else {
                continue;
            };
            let mut components = 1;
            let scalar = loop {
                match self.types.get(&ty).ok_or(Error::Code)?.shape {
                    Type::Scalar(scalar, _) => break scalar,
                    Type::Element(element) => ty = element,
                    Type::Vector(element, count) => {
                        components = count;
                        ty = element;
                    }
                }
            };
            let out = if storage == StorageClass::Input {
                &mut self.result.inputs
            } else {
                &mut self.result.outputs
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
        self.result
            .inputs
            .sort_unstable_by_key(|io| (io.location, io.component));
        self.result
            .outputs
            .sort_unstable_by_key(|io| (io.location, io.component));
        Ok(self.result)
    }
}
