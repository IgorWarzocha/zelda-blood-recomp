//! Reflect the interface actually emitted, not every host-available binding.
//! One rspirv parse supplies types, decorations, capabilities and execution modes.
//! `OpFmaKHR` widths stay here: the parser does not classify them.
use std::collections::BTreeMap;

use rspirv::binary::{Consumer, ParseAction, parse_words};
use rspirv::dr::{Instruction, ModuleHeader, Operand};
use rspirv::spirv::{BuiltIn, Capability, Decoration, ExecutionMode, Op, StorageClass};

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
    builtin: Option<BuiltIn>,
    flat: bool,
    per_primitive: bool,
}

#[derive(Default)]
struct Reflector {
    types: BTreeMap<u32, Type>,
    variables: Vec<(u32, u32, StorageClass)>,
    decorations: BTreeMap<u32, Decorations>,
    fma_types: FmaTypes,
    shader_fma: FmaFeatures,
    cooperative_matrix: bool,
    vulkan_memory_model: bool,
    preserved_float16: bool,
    denorm_flush_32: bool,
    mesh_output: Option<MeshOutput>,
}

pub(crate) fn reflect(words: &[u32]) -> Result<Reflected, Error> {
    let mut reflector = Reflector::default();
    if parse_words(words, &mut reflector).is_err() {
        return Err(Error::Code);
    }
    reflector.finish()
}

impl Consumer for Reflector {
    fn initialize(&mut self) -> ParseAction {
        ParseAction::Continue
    }

    fn finalize(&mut self) -> ParseAction {
        ParseAction::Continue
    }

    fn consume_header(&mut self, _: ModuleHeader) -> ParseAction {
        ParseAction::Continue
    }

    fn consume_instruction(&mut self, inst: Instruction) -> ParseAction {
        if self.note(&inst).is_err() {
            ParseAction::Stop
        } else {
            ParseAction::Continue
        }
    }
}

impl Reflector {
    fn note(&mut self, inst: &Instruction) -> Result<(), ()> {
        match inst.class.opcode {
            Op::TypeInt => {
                let id = inst.result_id.ok_or(())?;
                let signed = literal(inst.operands.get(1)).ok_or(())?;
                self.types.insert(
                    id,
                    Type::Scalar(if signed == 0 {
                        Scalar::Uint
                    } else {
                        Scalar::Sint
                    }),
                );
            }
            Op::TypeFloat => {
                let id = inst.result_id.ok_or(())?;
                let width = literal(inst.operands.first()).ok_or(())?;
                self.types.insert(id, Type::Scalar(Scalar::Float));
                self.fma_types.declare(22, id, &[width]);
            }
            Op::TypeVector => {
                let id = inst.result_id.ok_or(())?;
                let element = id_ref(inst.operands.first()).ok_or(())?;
                let count = literal(inst.operands.get(1)).ok_or(())?;
                self.types.insert(id, Type::Vector(element, count));
                self.fma_types.declare(23, id, &[element, count]);
            }
            Op::TypeArray | Op::TypeRuntimeArray => {
                let id = inst.result_id.ok_or(())?;
                self.types
                    .insert(id, Type::Element(id_ref(inst.operands.first()).ok_or(())?));
            }
            Op::TypePointer => {
                let id = inst.result_id.ok_or(())?;
                self.types
                    .insert(id, Type::Element(id_ref(inst.operands.get(1)).ok_or(())?));
            }
            Op::Variable => self.variable(inst)?,
            Op::Decorate => self.decorate(inst)?,
            Op::Capability => self.capability(inst),
            Op::ExecutionMode => self.execution_mode(inst),
            Op::FmaKHR => {
                let width = self.fma_types.get(inst.result_type.ok_or(())?).ok_or(())?;
                self.shader_fma = self.shader_fma.union(width);
            }
            _ => {}
        }
        Ok(())
    }

    fn variable(&mut self, inst: &Instruction) -> Result<(), ()> {
        let (Some(id), Some(ty)) = (inst.result_id, inst.result_type) else {
            return Err(());
        };
        if let Some(Operand::StorageClass(storage @ (StorageClass::Input | StorageClass::Output))) =
            inst.operands.first()
        {
            self.variables.push((id, ty, *storage));
        }
        Ok(())
    }

    fn decorate(&mut self, inst: &Instruction) -> Result<(), ()> {
        let Some(Operand::IdRef(target)) = inst.operands.first() else {
            return Ok(());
        };
        let entry = self.decorations.entry(*target).or_default();
        match inst.operands.get(1) {
            Some(Operand::Decoration(Decoration::Location)) => {
                entry.location = literal(inst.operands.get(2));
            }
            Some(Operand::Decoration(Decoration::Component)) => {
                entry.component = literal(inst.operands.get(2)).ok_or(())?;
            }
            Some(Operand::Decoration(Decoration::BuiltIn)) => {
                entry.builtin = match inst.operands.get(2) {
                    Some(Operand::BuiltIn(built_in)) => Some(*built_in),
                    _ => None,
                };
            }
            Some(Operand::Decoration(Decoration::Flat)) => entry.flat = true,
            Some(Operand::Decoration(Decoration::PerPrimitiveEXT)) => entry.per_primitive = true,
            _ => {}
        }
        Ok(())
    }

    fn capability(&mut self, inst: &Instruction) {
        if let Some(Operand::Capability(capability)) = inst.operands.first() {
            match capability {
                Capability::CooperativeMatrixKHR => self.cooperative_matrix = true,
                Capability::VulkanMemoryModel => self.vulkan_memory_model = true,
                Capability::DenormPreserve => self.preserved_float16 = true,
                Capability::DenormFlushToZero => self.denorm_flush_32 = true,
                _ => {}
            }
        }
    }

    fn execution_mode(&mut self, inst: &Instruction) {
        if self.mesh_output.is_some() {
            return;
        }
        self.mesh_output = match inst.operands.get(1) {
            Some(Operand::ExecutionMode(ExecutionMode::OutputPoints)) => Some(MeshOutput::Points),
            Some(Operand::ExecutionMode(ExecutionMode::OutputLinesEXT)) => Some(MeshOutput::Lines),
            Some(Operand::ExecutionMode(ExecutionMode::OutputTrianglesEXT)) => {
                Some(MeshOutput::Triangles)
            }
            _ => None,
        };
    }

    fn finish(self) -> Result<Reflected, Error> {
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        let mut shading_rate = false;
        for (variable, mut ty, storage) in self.variables {
            let Some(decoration) = self.decorations.get(&variable) else {
                continue;
            };
            shading_rate |= storage == StorageClass::Output
                && decoration.builtin == Some(BuiltIn::PrimitiveShadingRateKHR);
            let Some(location) = decoration.location else {
                continue;
            };
            let mut components = 1;
            let scalar = loop {
                match self.types.get(&ty).ok_or(Error::Code)? {
                    Type::Scalar(scalar) => break *scalar,
                    Type::Element(element) => ty = *element,
                    Type::Vector(element, count) => {
                        components = *count;
                        ty = *element;
                    }
                }
            };
            let out = if storage == StorageClass::Input {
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
            cooperative_matrix: self.cooperative_matrix,
            vulkan_memory_model: self.vulkan_memory_model,
            preserved_float16: self.preserved_float16,
            denorm_flush_32: self.denorm_flush_32,
            shader_fma: self.shader_fma,
            mesh_output: self.mesh_output,
        })
    }
}

fn literal(operand: Option<&Operand>) -> Option<u32> {
    match operand {
        Some(Operand::LiteralBit32(value)) => Some(*value),
        _ => None,
    }
}

fn id_ref(operand: Option<&Operand>) -> Option<u32> {
    match operand {
        Some(Operand::IdRef(value)) => Some(*value),
        _ => None,
    }
}
