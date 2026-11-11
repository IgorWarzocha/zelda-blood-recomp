//! EXT task/mesh entry wrappers and native linear-byte ISBE stage buffers.
//! Guest exits return to a uniform wrapper before payload publication/export.
use super::*;
use crate::{instruction::Word, mesh_info::Info};

#[derive(Clone)]
struct Output {
    primitive: bool,
    line: u32,
    variable: u32,
    scalar: u32,
}

#[derive(Clone)]
pub(super) struct State {
    info: Info,
    payload: u32,
    attributes: u32,
    map: u32,
    count: u32,
    local: u32,
    group: u32,
    groups: u32,
    indices: u32,
    outputs: Vec<Output>,
}

fn array(module: &mut Module, scalar: u32, count: u32, storage: u32, uint: u32) -> u32 {
    let count = module.constant(uint, count.max(1));
    let array = module.type_array(scalar, count);
    let pointer = module.type_pointer(storage, array);
    module.variable(pointer, storage)
}
impl State {
    pub fn declare(module: &mut Module, info: &Info, uint: u32) -> Result<Self, Error> {
        module.extension("SPV_EXT_mesh_shader");
        module.capability_raw(5283);
        let payload = array(module, uint, info.payload_words, 5402, uint);
        let attributes = if info.task {
            0
        } else {
            array(module, uint, info.attribute_words(), 4, uint)
        };
        let map = if info.task {
            0
        } else {
            array(module, uint, info.map_words(), 4, uint)
        };
        let count = if info.task {
            0
        } else {
            array(module, uint, 1, 4, uint)
        };
        let input = module.type_pointer(1, uint);
        let local = module.variable(input, 1);
        module.decorate(local, 11, &[29]);
        let vec3 = module.type_vector(uint, 3);
        let input = module.type_pointer(1, vec3);
        let group = module.variable(input, 1);
        module.decorate(group, 11, &[26]);
        let groups = module.variable(input, 1);
        module.decorate(groups, 11, &[24]);
        let mut outputs = Vec::new();
        let mut position = None;
        for primitive in [false, true] {
            let lines = if primitive {
                &info.primitive_lines
            } else {
                &info.vertex_lines
            };
            for &line in lines {
                if (primitive && (line == 27 || (28..32).contains(&line)))
                    || (!primitive && (23..27).contains(&line))
                {
                    return Err(Error::Control);
                }
                let scalar = if line < 27 { uint } else { module.type_float() };
                let variable = if (28..32).contains(&line) {
                    if let Some(position) = position {
                        position
                    } else {
                        let vec4 = module.type_vector(scalar, 4);
                        let variable = array(module, vec4, info.vertices, 3, uint);
                        module.decorate(variable, 11, &[0]);
                        position = Some(variable);
                        variable
                    }
                } else {
                    array(
                        module,
                        scalar,
                        if primitive {
                            info.primitives
                        } else {
                            info.vertices
                        },
                        3,
                        uint,
                    )
                };
                if line >= 32 {
                    module.decorate(variable, 30, &[(line - 32) / 4]);
                    module.decorate(variable, 31, &[(line - 32) % 4]);
                } else if line < 28 {
                    module.decorate(
                        variable,
                        11,
                        &[match line {
                            23 => 4432,
                            24 => 7,
                            25 => 9,
                            26 => 10,
                            27 => 1,
                            28..=31 => 0,
                            _ => return Err(Error::Control),
                        }],
                    );
                }
                if primitive {
                    module.decorate(variable, 5271, &[]);
                }
                if line < 27 {
                    module.decorate(variable, 14, &[]);
                }
                outputs.push(Output {
                    primitive,
                    line,
                    variable,
                    scalar,
                });
            }
        }
        let indices = if info.task {
            0
        } else {
            let ty = if info.indices == 1 {
                uint
            } else {
                module.type_vector(uint, info.indices)
            };
            let variable = array(module, ty, info.primitives, 3, uint);
            module.decorate(variable, 11, &[5293 + info.indices]);
            variable
        };
        Ok(Self {
            info: info.clone(),
            payload,
            attributes,
            map,
            count,
            local,
            group,
            groups,
            indices,
            outputs,
        })
    }
    pub fn interface(&self) -> Vec<u32> {
        let mut result = vec![
            self.payload,
            self.attributes,
            self.map,
            self.count,
            self.local,
            self.group,
            self.groups,
            self.indices,
        ];
        result.extend(self.outputs.iter().map(|o| o.variable));
        result.retain(|&id| id != 0);
        result.sort_unstable();
        result.dedup();
        result
    }
}

impl Gen {
    fn mesh_pointer(&mut self, variable: u32, index: u32, storage: u32) -> u32 {
        let pointer = self.module.type_pointer(storage, self.uint_ty);
        self.module.access_chain(pointer, variable, &[index])
    }
    fn mesh_read(&mut self, variable: u32, index: u32, storage: u32) -> u32 {
        let pointer = self.mesh_pointer(variable, index, storage);
        self.module.load(self.uint_ty, pointer)
    }
    fn mesh_barrier(&mut self) {
        let workgroup = self.uconst(2);
        let semantics = self.uconst(0x108);
        self.module.code(224, &[workgroup, workgroup, semantics]);
    }
    pub(in crate::emit) fn native_mesh_modes(&mut self, function: u32) {
        let Some(mesh) = self.native.as_ref().and_then(|n| n.mesh.as_ref()) else {
            return;
        };
        if !mesh.info.task {
            self.module
                .execution_mode(function, 26, &[mesh.info.vertices]);
            self.module
                .execution_mode(function, 5270, &[mesh.info.primitives]);
            self.module.execution_mode(
                function,
                match mesh.info.indices {
                    1 => 27,
                    2 => 5269,
                    _ => 5298,
                },
                &[],
            );
        }
    }
    pub(in crate::emit) fn native_mesh_entry(&mut self, guest: u32) -> Result<u32, Error> {
        let mesh = self
            .native
            .as_ref()
            .and_then(|n| n.mesh.as_ref())
            .ok_or(Error::Control)?
            .clone();
        let function = self.module.id();
        self.module
            .function(function, self.void_ty, self.function_ty);
        self.module.label();
        let local = self.module.load(self.uint_ty, mesh.local);
        if !mesh.info.task {
            let first = self.module.with_id(170, self.bool_ty, &[local, self.zero]);
            let init = self.module.id();
            let merged = self.module.id();
            self.module.selection_merge(merged);
            self.module.branch_cond(first, init, merged);
            self.module.label_id(init);
            let pointer = self.mesh_pointer(mesh.count, self.zero, 4);
            self.module.store(pointer, self.zero);
            self.module.branch(merged);
            self.module.label_id(merged);
            self.mesh_barrier();
        }
        self.module.with_id(57, self.void_ty, &[guest]);
        self.mesh_barrier();
        if mesh.info.task {
            let count = self.mesh_read(mesh.payload, self.one, 5402);
            self.module
                .code(5294, &[count, self.one, self.one, mesh.payload]);
            // EmitMeshTasksEXT terminates this block; no OpReturn follows.
        } else {
            let count = self.mesh_read(mesh.count, self.zero, 4);
            let max_primitives = self.uconst(mesh.info.primitives);
            let count = self
                .module
                .ext(self.uint_ty, self.glsl, 38, &[count, max_primitives]);
            let max_vertices = self.uconst(mesh.info.vertices);
            self.module.code(5295, &[max_vertices, count]);
            for primitive in [false, true] {
                let limit = if primitive {
                    mesh.info.primitives
                } else {
                    mesh.info.vertices
                };
                for first in (0..limit).step_by(mesh.info.threads as usize) {
                    let first = self.uconst(first);
                    let index = self.module.with_id(128, self.uint_ty, &[local, first]);
                    let bound = if primitive { count } else { max_vertices };
                    let active = self.module.with_id(176, self.bool_ty, &[index, bound]);
                    let body = self.module.id();
                    let merged = self.module.id();
                    self.module.selection_merge(merged);
                    self.module.branch_cond(active, body, merged);
                    self.module.label_id(body);
                    if primitive {
                        let size = self.uconst(mesh.info.indices);
                        let start = self.module.with_id(132, self.uint_ty, &[index, size]);
                        let mut indices = Vec::new();
                        for component in 0..mesh.info.indices {
                            let at = self.uconst(4 + component);
                            let at = self.module.with_id(128, self.uint_ty, &[start, at]);
                            let value = self.mesh_read(mesh.map, at, 4);
                            let last = self.uconst(mesh.info.vertices - 1);
                            indices.push(self.module.ext(
                                self.uint_ty,
                                self.glsl,
                                38,
                                &[value, last],
                            ));
                        }
                        let (ty, value) = if mesh.info.indices == 1 {
                            (self.uint_ty, indices[0])
                        } else {
                            let ty = self.module.type_vector(self.uint_ty, mesh.info.indices);
                            (ty, self.module.with_id(80, ty, &indices))
                        };
                        let pointer = self.module.type_pointer(3, ty);
                        let pointer = self.module.access_chain(pointer, mesh.indices, &[index]);
                        self.module.store(pointer, value);
                    }
                    self.native_mesh_copy_lines(&mesh, index, primitive)?;
                    self.module.branch(merged);
                    self.module.label_id(merged);
                }
            }
            self.module.ret();
        }
        self.module.function_end();
        Ok(function)
    }
    fn native_mesh_copy_lines(
        &mut self,
        mesh: &State,
        index: u32,
        primitive: bool,
    ) -> Result<(), Error> {
        let lines = if primitive {
            &mesh.info.primitive_lines
        } else {
            &mesh.info.vertex_lines
        };
        let shift = self.uconst(5);
        let row = self.module.with_id(194, self.uint_ty, &[index, shift]);
        let pitch = self.uconst(lines.len() as u32 * 32);
        let first = self.module.with_id(132, self.uint_ty, &[row, pitch]);
        let mask = self.uconst(31);
        let lane = self.module.with_id(199, self.uint_ty, &[index, mask]);
        let first = self.module.with_id(128, self.uint_ty, &[first, lane]);
        let region = self.uconst(if primitive {
            mesh.info.primitive_base()
        } else {
            0
        });
        let first = self.module.with_id(128, self.uint_ty, &[first, region]);
        for (ordinal, line) in lines.iter().enumerate() {
            let offset = self.uconst(ordinal as u32 * 32);
            let at = self.module.with_id(128, self.uint_ty, &[first, offset]);
            let value = self.mesh_read(mesh.attributes, at, 4);
            let output = mesh
                .outputs
                .iter()
                .find(|o| o.primitive == primitive && o.line == *line)
                .unwrap();
            let value = if *line == 23 {
                self.native_map_rate(value)?
            } else if *line < 27 {
                value
            } else {
                self.bitcast(output.scalar, value)
            };
            let pointer = self.module.type_pointer(3, output.scalar);
            let indexes = if (28..32).contains(line) {
                vec![index, self.uconst(line - 28)]
            } else {
                vec![index]
            };
            let pointer = self.module.access_chain(pointer, output.variable, &indexes);
            self.module.store(pointer, value);
        }
        Ok(())
    }

    fn native_linear_mesh_group(&mut self, mesh: &State) -> u32 {
        let id = self.module.load(self.vec3u, mesh.group);
        let size = self.module.load(self.vec3u, mesh.groups);
        let x = self.module.with_id(81, self.uint_ty, &[id, 0]);
        let y = self.module.with_id(81, self.uint_ty, &[id, 1]);
        let z = self.module.with_id(81, self.uint_ty, &[id, 2]);
        let sx = self.module.with_id(81, self.uint_ty, &[size, 0]);
        let sy = self.module.with_id(81, self.uint_ty, &[size, 1]);
        let z = self.module.with_id(132, self.uint_ty, &[z, sy]);
        let yz = self.module.with_id(128, self.uint_ty, &[y, z]);
        let yz = self.module.with_id(132, self.uint_ty, &[yz, sx]);
        self.module.with_id(128, self.uint_ty, &[x, yz])
    }

    pub(super) fn native_stage_buffer(&mut self, word: Word) -> Result<(), Error> {
        let Some(mesh) = self.native.as_ref().and_then(|n| n.mesh.as_ref()).cloned() else {
            return Err(self.native_mode(word));
        };
        let write = word.opcode() == 0x927;
        let region = word.bits(76, 2);
        let output = word.bits(79, 1) != 0;
        let wide = word.bits(75, 1) != 0;
        if word.word(2) & !0xf800 != 0
            || !matches!(region, 0 | 3)
            || (write && !output)
            || (!write && region != 3)
        {
            return Err(self.native_mode(word));
        }
        let base = self.reg(word.bits(24, 8) as u8);
        let offset = self.uconst(word.bits(40, 24));
        let address = self.module.with_id(128, self.uint_ty, &[base, offset]);
        let two = self.uconst(2);
        let index = self.module.with_id(194, self.uint_ty, &[address, two]);
        let (variable, storage, count, index) = if region == 0 && write {
            if mesh.info.task {
                return Err(self.native_mode(word));
            }
            if wide {
                if word.bits(24, 8) != 255 || word.bits(40, 24) != 3 || word.bits(78, 1) != 0 {
                    return Err(self.native_mode(word));
                }
                (mesh.count, 4, 1, self.zero)
            } else {
                (mesh.map, 4, mesh.info.map_words(), address)
            }
        } else if mesh.info.task || !output {
            (mesh.payload, 5402, mesh.info.payload_words, index)
        } else {
            (mesh.attributes, 4, mesh.info.attribute_words(), index)
        };
        let input_group = !write && !output && mesh.info.task;
        let group_override = !write && !output && !mesh.info.task;
        let data = word.bits(if write { 32 } else { 16 }, 8) as u8;
        if input_group {
            let group = self.native_linear_mesh_group(&mesh);
            let first = self.native_root32(83);
            let group = self.module.with_id(128, self.uint_ty, &[group, first]);
            let group = if wide {
                group
            } else {
                let mask = self.uconst(3);
                let lane = self.module.with_id(199, self.uint_ty, &[address, mask]);
                let three = self.uconst(3);
                let shift = self.module.with_id(196, self.uint_ty, &[lane, three]);
                let value = self.module.with_id(194, self.uint_ty, &[group, shift]);
                let mask = self.uconst(255);
                self.module.with_id(199, self.uint_ty, &[value, mask])
            };
            if data != 255 {
                self.module.store(self.regs[data as usize], group);
            }
            return Ok(());
        }
        let bound = self.uconst(count);
        let valid = self.module.with_id(176, self.bool_ty, &[index, bound]);
        let body = self.module.id();
        let fault = self.module.id();
        let merged = self.module.id();
        self.module.selection_merge(merged);
        self.module.branch_cond(valid, body, fault);
        self.module.label_id(fault);
        let guest = self.native_widen(address);
        let site = self.native.as_ref().unwrap().site;
        self.native_fault(
            guest,
            if wide { 4 } else { 1 },
            ACCESS_SHARED | if write { ACCESS_WRITE } else { ACCESS_READ },
            site,
        );
        self.module.branch(merged);
        self.module.label_id(body);
        if write {
            let value = self.reg(data);
            let value = if wide {
                value
            } else {
                let mask = self.uconst(255);
                self.module.with_id(199, self.uint_ty, &[value, mask])
            };
            if region == 3 && !wide {
                return Err(self.native_mode(word));
            }
            let pointer = self.mesh_pointer(variable, index, storage);
            self.module.store(pointer, value);
        } else {
            let mut value = self.mesh_read(variable, index, storage);
            if group_override {
                let mut group = self.native_linear_mesh_group(&mesh);
                if !mesh.info.paired_task {
                    let first = self.native_root32(83);
                    group = self.module.with_id(128, self.uint_ty, &[group, first]);
                }
                let zero = self
                    .module
                    .with_id(170, self.bool_ty, &[address, self.zero]);
                value = self
                    .module
                    .with_id(169, self.uint_ty, &[zero, group, value]);
            }
            if !wide {
                let mask = self.uconst(3);
                let lane = self.module.with_id(199, self.uint_ty, &[address, mask]);
                let three = self.uconst(3);
                let shift = self.module.with_id(196, self.uint_ty, &[lane, three]);
                value = self.module.with_id(194, self.uint_ty, &[value, shift]);
                let mask = self.uconst(255);
                value = self.module.with_id(199, self.uint_ty, &[value, mask]);
            }
            if data != 255 {
                self.module.store(self.regs[data as usize], value);
            }
        }
        self.module.branch(merged);
        self.module.label_id(merged);
        Ok(())
    }
}
