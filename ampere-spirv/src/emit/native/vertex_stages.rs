//! Arrayed geometry/tessellation IO. Native vertex handles index actual input
//! vertices; tessellation-control output is owned by BuiltIn InvocationId.
use super::*;
use crate::instruction::Word;
use rspirv2::core::inst::{OpEmitVertex, OpEndPrimitive};
use rspirv2::core::operands::{BuiltIn, Capability, Decoration, ExecutionMode, StorageClass};
use rspirv2::operand::LiteralInteger;

#[derive(Clone, Copy)]
struct Attribute {
    variable: u32,
    scalar: u32,
    storage: StorageClass,
    vertices: u32,
    component: Option<u32>,
}

pub(in crate::emit) struct State {
    attributes: BTreeMap<(u32, bool, bool), Attribute>,
    invocation: u32,
    input_vertices: u32,
    modes: Vec<ExecutionMode>,
}

impl State {
    pub fn declare(
        module: &mut Module,
        guest: &Guest,
        insts: &[Inst],
        spec: &Specialization,
        uint: u32,
    ) -> Result<Option<Self>, Error> {
        if !matches!(
            guest.stage,
            Stage::Geometry | Stage::TessControl | Stage::TessEval
        ) {
            return Ok(None);
        }
        let (modes, input_vertices) = execution_modes(guest, spec)?;
        let invocation = if matches!(guest.stage, Stage::Geometry | Stage::TessControl) {
            let pointer = module.type_pointer(StorageClass::Input, uint);
            let variable = module.variable(pointer, StorageClass::Input);
            module.decorate(variable, Decoration::BuiltIn(BuiltIn::InvocationId));
            variable
        } else {
            0
        };
        let float = module.type_float();
        let int = module.type_int(32, 1);
        let mut attributes = BTreeMap::new();
        let mut declarations = BTreeMap::new();
        for (index, inst) in insts.iter().enumerate() {
            if !matches!(inst, Inst::AttrLoad { .. } | Inst::AttrStore { .. }) {
                continue;
            }
            let word = guest.words[index];
            let load = word.opcode() == 0x321;
            let patch = word.bits(76, 1) != 0;
            let mut output = !load || word.bits(79, 1) != 0;
            let base = word.bits(40, 10);
            if patch && guest.stage == Stage::Geometry {
                return Err(Error::Mode {
                    index,
                    opcode: word.opcode(),
                });
            }
            if patch && (output != (guest.stage == Stage::TessControl)) {
                return Err(Error::Mode {
                    index,
                    opcode: word.opcode(),
                });
            }
            for lane in 0..word.bits(74, 2) + 1 {
                let address = base + lane * 4;
                // Native TE marks tess coordinates .O but these are Vulkan inputs.
                if !patch && matches!(address, 0x2f0 | 0x2f4) && guest.stage == Stage::TessEval {
                    output = false;
                }
                let storage = if output {
                    StorageClass::Output
                } else {
                    StorageClass::Input
                };
                let (group, component, width, builtin, location, scalar, per_vertex) = if patch {
                    match address {
                        0..=0xc => (
                            0,
                            Some(address / 4),
                            4,
                            Some(BuiltIn::TessLevelOuter),
                            None,
                            float,
                            false,
                        ),
                        0x10..=0x14 => (
                            0x10,
                            Some((address - 0x10) / 4),
                            2,
                            Some(BuiltIn::TessLevelInner),
                            None,
                            float,
                            false,
                        ),
                        0x18..=0x1fc => (
                            address,
                            None,
                            1,
                            None,
                            Some(((address - 0x18) / 16, (address - 0x18) % 16 / 4)),
                            float,
                            false,
                        ),
                        _ => {
                            return Err(Error::Attribute {
                                index,
                                address: address as u16,
                            });
                        }
                    }
                } else {
                    match address {
                        0x5c if output && guest.stage == Stage::Geometry => (
                            address,
                            None,
                            1,
                            Some(BuiltIn::PrimitiveShadingRateKHR),
                            None,
                            uint,
                            false,
                        ),
                        0x60 => (
                            address,
                            None,
                            1,
                            Some(BuiltIn::PrimitiveId),
                            None,
                            int,
                            false,
                        ),
                        0x64 if output => {
                            (address, None, 1, Some(BuiltIn::Layer), None, int, false)
                        }
                        0x68 if output => (
                            address,
                            None,
                            1,
                            Some(BuiltIn::ViewportIndex),
                            None,
                            int,
                            false,
                        ),
                        0x6c if output => (
                            address,
                            None,
                            1,
                            Some(BuiltIn::PointSize),
                            None,
                            float,
                            true,
                        ),
                        0x70..=0x7c => (
                            0x70,
                            Some((address - 0x70) / 4),
                            4,
                            Some(BuiltIn::Position),
                            None,
                            float,
                            true,
                        ),
                        0x80..=0x27c => {
                            let location = (address - 0x80) / 16;
                            let component = (address - 0x80) % 16 / 4;
                            let scalar = if !output {
                                match spec
                                    .inputs
                                    .iter()
                                    .find(|i| {
                                        i.location == location
                                            && u32::from(i.component) == component
                                    })
                                    .map(|i| i.scalar)
                                {
                                    Some(Scalar::Uint) => uint,
                                    Some(Scalar::Sint) => int,
                                    _ => float,
                                }
                            } else {
                                float
                            };
                            (
                                address,
                                None,
                                1,
                                None,
                                Some((location, component)),
                                scalar,
                                true,
                            )
                        }
                        0x2c0..=0x2dc => {
                            module.capability(Capability::ClipDistance);
                            (
                                0x2c0,
                                Some((address - 0x2c0) / 4),
                                8,
                                Some(BuiltIn::ClipDistance),
                                None,
                                float,
                                true,
                            )
                        }
                        0x2f0..=0x2f4 if guest.stage == Stage::TessEval => (
                            0x2f0,
                            Some((address - 0x2f0) / 4),
                            3,
                            Some(BuiltIn::TessCoord),
                            None,
                            float,
                            false,
                        ),
                        _ => {
                            return Err(Error::Attribute {
                                index,
                                address: address as u16,
                            });
                        }
                    }
                };
                let vertices = if per_vertex {
                    if !output {
                        input_vertices
                    } else if guest.stage == Stage::TessControl {
                        guest.info.max_output_vertices
                    } else {
                        0
                    }
                } else {
                    0
                };
                let key = (group, patch, output);
                let variable = if let Some(&variable) = declarations.get(&key) {
                    variable
                } else {
                    let mut ty = if width == 4 && builtin == Some(BuiltIn::Position) {
                        module.type_vector(scalar, 4)
                    } else if builtin == Some(BuiltIn::TessCoord) {
                        module.type_vector(scalar, 3)
                    } else if width > 1 {
                        let length = module.constant(uint, width);
                        module.type_array(scalar, length)
                    } else {
                        scalar
                    };
                    if vertices != 0 {
                        let length = module.constant(uint, vertices);
                        ty = module.type_array(ty, length);
                    }
                    let pointer = module.type_pointer(storage, ty);
                    let variable = module.variable(pointer, storage);
                    if let Some(builtin) = builtin {
                        module.decorate(variable, Decoration::BuiltIn(builtin));
                    }
                    if let Some((location, component)) = location {
                        module.decorate(variable, Decoration::Location(LiteralInteger(location)));
                        module.decorate(variable, Decoration::Component(LiteralInteger(component)));
                    }
                    if patch {
                        module.decorate(variable, Decoration::Patch);
                    }
                    declarations.insert(key, variable);
                    variable
                };
                attributes.insert(
                    (address, patch, output),
                    Attribute {
                        variable,
                        scalar,
                        storage,
                        vertices,
                        component,
                    },
                );
            }
        }
        Ok(Some(Self {
            attributes,
            invocation,
            input_vertices,
            modes,
        }))
    }

    pub fn interface(&self) -> Vec<u32> {
        let mut variables: Vec<_> = self.attributes.values().map(|a| a.variable).collect();
        if self.invocation != 0 {
            variables.push(self.invocation);
        }
        variables.sort_unstable();
        variables.dedup();
        variables
    }
}

impl Gen {
    pub(in crate::emit) fn native_vertex_modes(&mut self, function: u32) {
        if let Some(stage) = self.native.as_ref().and_then(|n| n.vertex_stage.as_ref()) {
            for mode in stage.modes.iter().cloned() {
                self.module.execution_mode(function, mode);
            }
        }
    }

    pub(in crate::emit) fn native_vertex_special(&mut self, id: u32) -> Result<u32, Error> {
        let state = self.native.as_ref().unwrap().vertex_stage.as_ref().unwrap();
        if id == 29 {
            return Ok(self.uconst(state.input_vertices << 16));
        }
        if state.invocation == 0 {
            return Err(Error::Code);
        }
        Ok(self.module.load(self.uint_ty, state.invocation))
    }

    pub(in crate::emit) fn native_vertex_attribute(&mut self) -> Result<(), Error> {
        let word = self
            .native
            .as_ref()
            .unwrap()
            .instruction
            .ok_or(Error::Code)?;
        let load = word.opcode() == 0x321;
        let patch = word.bits(76, 1) != 0;
        let mut output = !load || word.bits(79, 1) != 0;
        let base = word.bits(40, 10);
        let count = word.bits(74, 2) + 1;
        let register = word.bits(if load { 16 } else { 32 }, 8);
        let vertex = self.reg(word.bits(32, 8) as u8);
        let state = self.native.as_ref().unwrap().vertex_stage.as_ref().unwrap();
        let invocation = state.invocation;
        let input_vertices = state.input_vertices;
        let mut lanes = Vec::with_capacity(count as usize);
        for lane in 0..count {
            let address = base + lane * 4;
            if !patch && matches!(address, 0x2f0 | 0x2f4) && self.stage == Stage::TessEval {
                output = false;
            }
            let attribute = *state
                .attributes
                .get(&(address, patch, output))
                .ok_or(Error::Code)?;
            lanes.push((lane, address, output, attribute));
        }
        // BuiltIn::InvocationId is guaranteed < max_output_vertices by Vulkan,
        // so TessControl output attributes require no bounds check.
        let needs_invocation = lanes
            .iter()
            .any(|&(_, _, lane_output, attribute)| lane_output && attribute.vertices != 0);
        let invocation_id = needs_invocation.then(|| self.module.load(self.uint_ty, invocation));
        let checked_count = lanes
            .iter()
            .filter(|&&(_, _, lane_output, attribute)| !lane_output && attribute.vertices != 0)
            .count();
        if checked_count == 0 {
            for (lane, address, lane_output, attribute) in lanes {
                self.emit_vertex_attribute_lane(
                    lane,
                    address,
                    lane_output,
                    attribute,
                    load,
                    register,
                    vertex,
                    invocation_id,
                )?;
            }
            return Ok(());
        }
        // Hoist the single `vertex < input_vertices` check outside the lane loop
        // (1 guard per ALD/AST instead of up to 4).
        let emit_unchecked = |this: &mut Self| -> Result<(), Error> {
            for &(lane, address, lane_output, attribute) in &lanes {
                if !lane_output && attribute.vertices != 0 {
                    continue;
                }
                this.emit_vertex_attribute_lane(
                    lane,
                    address,
                    lane_output,
                    attribute,
                    load,
                    register,
                    vertex,
                    invocation_id,
                )?;
            }
            Ok(())
        };
        if checked_count < lanes.len() {
            emit_unchecked(self)?;
        }
        let limit = self.uconst(input_vertices);
        let valid = spv_binary!(self.module, OpULessThan, self.bool_ty, vertex, limit);
        let body = self.module.id();
        let merge = self.module.id();
        self.module.selection_merge(merge);
        if self.native_fault_reporting() {
            let fault = self.module.id();
            self.module.branch_cond(valid, body, fault);
            self.module.label_id(fault);
            let guest = self.native_widen(vertex);
            let site = self.native.as_ref().unwrap().site;
            self.native_fault(
                guest,
                4,
                ACCESS_ATTRIBUTE | if load { ACCESS_READ } else { ACCESS_WRITE },
                site,
            );
            self.module.branch(merge);
        } else {
            self.module.branch_cond(valid, body, merge);
        }
        self.module.label_id(body);
        for (lane, address, lane_output, attribute) in lanes {
            if !lane_output && attribute.vertices != 0 {
                self.emit_vertex_attribute_lane(
                    lane,
                    address,
                    lane_output,
                    attribute,
                    load,
                    register,
                    vertex,
                    invocation_id,
                )?;
            }
        }
        self.module.branch(merge);
        self.module.label_id(merge);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_vertex_attribute_lane(
        &mut self,
        lane: u32,
        address: u32,
        lane_output: bool,
        attribute: Attribute,
        load: bool,
        register: u32,
        vertex: u32,
        invocation_id: Option<u32>,
    ) -> Result<(), Error> {
        let mut indices = Vec::new();
        if attribute.vertices != 0 {
            indices.push(if lane_output {
                invocation_id.unwrap()
            } else {
                vertex
            });
        }
        if let Some(component) = attribute.component {
            indices.push(self.uconst(component));
        }
        let pointer = if indices.is_empty() {
            attribute.variable
        } else {
            let pointer = self
                .module
                .type_pointer(attribute.storage, attribute.scalar);
            self.module
                .access_chain(pointer, attribute.variable, &indices)
        };
        if load {
            let value = self.module.load(attribute.scalar, pointer);
            let value = if attribute.scalar == self.uint_ty {
                value
            } else {
                self.bitcast(self.uint_ty, value)
            };
            if register + lane < 255 {
                self.module
                    .store(self.regs[(register + lane) as usize], value);
            }
        } else {
            let value = self.reg(if register == 255 {
                255
            } else {
                (register + lane).min(255) as u8
            });
            let value = if address == 0x5c {
                self.native_map_rate(value)?
            } else if attribute.scalar == self.uint_ty {
                value
            } else {
                self.bitcast(attribute.scalar, value)
            };
            self.module.store(pointer, value);
        }
        Ok(())
    }

    pub(super) fn native_vertex_buffer(&mut self, word: Word) -> Result<(), Error> {
        if word.opcode() != 0x923
            || word.word(1) != 0
            || word.word(2) != 0
            || word.bits(24, 8) == 255
        {
            return Err(self.native_mode(word));
        }
        let value = self.reg(word.bits(24, 8) as u8);
        self.write(Dest::Reg(word.bits(16, 8) as u8), value, Guard::always());
        Ok(())
    }

    pub(super) fn native_geometry_out(&mut self, word: Word) -> Result<(), Error> {
        if self.stage != Stage::Geometry || word.word(2) & !0xc000 != 0 || word.bits(16, 8) != 255 {
            return Err(self.native_mode(word));
        }
        if (word.opcode() == 0x924 && word.word(1) != 0)
            || (word.opcode() == 0x324 && word.bits(32, 8) != 255)
        {
            return Err(self.native_mode(word));
        }
        if word.bits(78, 1) != 0 {
            self.module.emit(OpEmitVertex);
        }
        if word.bits(79, 1) != 0 {
            self.module.emit(OpEndPrimitive);
        }
        Ok(())
    }
}

// Typed geometry/tessellation execution modes and vertex-array extent.
fn execution_modes(
    guest: &Guest,
    spec: &Specialization,
) -> Result<(Vec<ExecutionMode>, u32), Error> {
    let mut modes = Vec::new();
    let input_vertices = match guest.stage {
        Stage::Geometry => {
            let input = spec.geometry_input.ok_or(Error::Control)?;
            modes.push(match input {
                GeometryInput::Points => ExecutionMode::InputPoints,
                GeometryInput::Lines => ExecutionMode::InputLines,
                GeometryInput::LinesAdjacency => ExecutionMode::InputLinesAdjacency,
                GeometryInput::Triangles => ExecutionMode::Triangles,
                GeometryInput::TrianglesAdjacency => ExecutionMode::InputTrianglesAdjacency,
            });
            modes.push(ExecutionMode::Invocations(LiteralInteger(
                guest.info.invocations,
            )));
            modes.push(match guest.info.output_topology {
                1 => ExecutionMode::OutputPoints,
                6 => ExecutionMode::OutputLineStrip,
                7 => ExecutionMode::OutputTriangleStrip,
                _ => return Err(Error::Control),
            });
            if guest.info.max_output_vertices == 0 {
                return Err(Error::Control);
            }
            modes.push(ExecutionMode::OutputVertices(LiteralInteger(
                guest.info.max_output_vertices,
            )));
            input.vertices()
        }
        Stage::TessControl => {
            if guest.info.max_output_vertices == 0 || guest.info.max_output_vertices > 32 {
                return Err(Error::Control);
            }
            modes.push(ExecutionMode::OutputVertices(LiteralInteger(
                guest.info.max_output_vertices,
            )));
            spec.patch_vertices
        }
        Stage::TessEval => {
            let tess = spec.tess_eval.ok_or(Error::Control)?;
            modes.push(match tess.domain {
                TessDomain::Triangles => ExecutionMode::Triangles,
                TessDomain::Quads => ExecutionMode::Quads,
                TessDomain::Isolines => ExecutionMode::Isolines,
            });
            modes.push(match tess.spacing {
                TessSpacing::Equal => ExecutionMode::SpacingEqual,
                TessSpacing::FractionalEven => ExecutionMode::SpacingFractionalEven,
                TessSpacing::FractionalOdd => ExecutionMode::SpacingFractionalOdd,
            });
            modes.push(if tess.clockwise {
                ExecutionMode::VertexOrderCw
            } else {
                ExecutionMode::VertexOrderCcw
            });
            if tess.point_mode {
                modes.push(ExecutionMode::PointMode);
            }
            spec.patch_vertices
        }
        _ => unreachable!(),
    };
    if input_vertices == 0 || input_vertices > 32 {
        return Err(Error::Control);
    }
    Ok((modes, input_vertices))
}
