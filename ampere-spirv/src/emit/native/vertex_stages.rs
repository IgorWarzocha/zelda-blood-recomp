//! Arrayed geometry/tessellation IO. Native vertex handles index actual input
//! vertices; tessellation-control output is owned by BuiltIn InvocationId.
use super::*;
use crate::instruction::Word;

#[derive(Clone, Copy)]
struct Attribute {
    variable: u32,
    scalar: u32,
    storage: u32,
    vertices: u32,
    component: Option<u32>,
}

pub(in crate::emit) struct State {
    attributes: BTreeMap<(u32, bool, bool), Attribute>,
    invocation: u32,
    input_vertices: u32,
    modes: Vec<(u32, Vec<u32>)>,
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
        let mut modes = Vec::new();
        let input_vertices = match guest.stage {
            Stage::Geometry => {
                let input = spec.geometry_input.ok_or(Error::Control)?;
                modes.push((
                    match input {
                        GeometryInput::Points => 19,
                        GeometryInput::Lines => 20,
                        GeometryInput::LinesAdjacency => 21,
                        GeometryInput::Triangles => 22,
                        GeometryInput::TrianglesAdjacency => 23,
                    },
                    vec![],
                ));
                modes.push((0, vec![guest.info.invocations]));
                modes.push((
                    match guest.info.output_topology {
                        1 => 27,
                        6 => 28,
                        7 => 29,
                        _ => return Err(Error::Control),
                    },
                    vec![],
                ));
                if guest.info.max_output_vertices == 0 {
                    return Err(Error::Control);
                }
                modes.push((26, vec![guest.info.max_output_vertices]));
                input.vertices()
            }
            Stage::TessControl => {
                if guest.info.max_output_vertices == 0 || guest.info.max_output_vertices > 32 {
                    return Err(Error::Control);
                }
                modes.push((26, vec![guest.info.max_output_vertices]));
                spec.patch_vertices
            }
            Stage::TessEval => {
                let tess = spec.tess_eval.ok_or(Error::Control)?;
                modes.push((
                    match tess.domain {
                        TessDomain::Triangles => 22,
                        TessDomain::Quads => 24,
                        TessDomain::Isolines => 25,
                    },
                    vec![],
                ));
                modes.push((
                    match tess.spacing {
                        TessSpacing::Equal => 1,
                        TessSpacing::FractionalEven => 2,
                        TessSpacing::FractionalOdd => 3,
                    },
                    vec![],
                ));
                modes.push((if tess.clockwise { 4 } else { 5 }, vec![]));
                if tess.point_mode {
                    modes.push((10, vec![]));
                }
                spec.patch_vertices
            }
            _ => unreachable!(),
        };
        if input_vertices == 0 || input_vertices > 32 {
            return Err(Error::Control);
        }
        let invocation = if matches!(guest.stage, Stage::Geometry | Stage::TessControl) {
            let pointer = module.type_pointer(1, uint);
            let variable = module.variable(pointer, 1);
            module.decorate(variable, 11, &[8]);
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
                let storage = if output { 3 } else { 1 };
                let (group, component, width, builtin, location, scalar, per_vertex) = if patch {
                    match address {
                        0..=0xc => (0, Some(address / 4), 4, Some(11), None, float, false),
                        0x10..=0x14 => (
                            0x10,
                            Some((address - 0x10) / 4),
                            2,
                            Some(12),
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
                        0x5c if output && guest.stage == Stage::Geometry => {
                            (address, None, 1, Some(4432), None, uint, false)
                        }
                        0x60 => (address, None, 1, Some(7), None, int, false),
                        0x64 if output => (address, None, 1, Some(9), None, int, false),
                        0x68 if output => (address, None, 1, Some(10), None, int, false),
                        0x6c if output => (address, None, 1, Some(1), None, float, true),
                        0x70..=0x7c => (
                            0x70,
                            Some((address - 0x70) / 4),
                            4,
                            Some(0),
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
                            module.capability_raw(32);
                            (
                                0x2c0,
                                Some((address - 0x2c0) / 4),
                                8,
                                Some(3),
                                None,
                                float,
                                true,
                            )
                        }
                        0x2f0..=0x2f4 if guest.stage == Stage::TessEval => (
                            0x2f0,
                            Some((address - 0x2f0) / 4),
                            3,
                            Some(13),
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
                    let mut ty = if width == 4 && builtin == Some(0) {
                        module.type_vector(scalar, 4)
                    } else if builtin == Some(13) {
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
                        module.decorate(variable, 11, &[builtin]);
                    }
                    if let Some((location, component)) = location {
                        module.decorate(variable, 30, &[location]);
                        module.decorate(variable, 31, &[component]);
                    }
                    if patch {
                        module.decorate(variable, 15, &[]);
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
            for (mode, literals) in stage.modes.clone() {
                self.module.execution_mode(function, mode, &literals);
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
        for lane in 0..count {
            let address = base + lane * 4;
            if !patch && matches!(address, 0x2f0 | 0x2f4) && self.stage == Stage::TessEval {
                output = false;
            }
            let state = self.native.as_ref().unwrap().vertex_stage.as_ref().unwrap();
            let attribute = *state
                .attributes
                .get(&(address, patch, output))
                .ok_or(Error::Code)?;
            let invocation = state.invocation;
            let mut indices = Vec::new();
            let merge = self.module.id();
            let mut bounded = false;
            if attribute.vertices != 0 {
                let vertex = if output {
                    self.module.load(self.uint_ty, invocation)
                } else {
                    vertex
                };
                let limit = self.uconst(attribute.vertices);
                let valid = self.module.with_id(176, self.bool_ty, &[vertex, limit]);
                let body = self.module.id();
                let fault = self.module.id();
                self.module.selection_merge(merge);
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
                self.module.label_id(body);
                indices.push(vertex);
                bounded = true;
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
            if bounded {
                self.module.branch(merge);
                self.module.label_id(merge);
            }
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
            self.module.code(218, &[]);
        }
        if word.bits(79, 1) != 0 {
            self.module.code(219, &[]);
        }
        Ok(())
    }
}
