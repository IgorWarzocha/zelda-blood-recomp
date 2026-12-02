//! Stage attributes, position stores and builtin value construction.
use super::*;
use rspirv2::core::operands::StorageClass;
use std::collections::BTreeSet;

impl Gen {
    pub(super) fn read_attr(
        &mut self,
        stage: Stage,
        address: u32,
        _load: bool,
    ) -> Result<u32, Error> {
        let Some(slot) = attribute::slot(address) else {
            if self.native.is_some() {
                return Err(Error::Attribute {
                    index: self.native.as_ref().unwrap().site as usize / 16,
                    address: address as u16,
                });
            }
            return Ok(self.zero);
        };
        let float = match (slot, stage) {
            (Slot::Position(component), Stage::Fragment) | (Slot::FragCoord(component), _) => {
                let var = *self
                    .inputs
                    .get(&Slot::FragCoord(0))
                    .ok_or(Error::Attribute {
                        index: 0,
                        address: address as u16,
                    })?;
                let index = self.uconst(u32::from(component));
                let pointer = self.module.access_chain(self.in_float, var, &[index]);
                self.module.load(self.float_ty, pointer)
            }
            (Slot::PointCoord(component), Stage::Fragment) => {
                let var = *self
                    .inputs
                    .get(&Slot::PointCoord(0))
                    .ok_or(Error::Attribute {
                        index: 0,
                        address: address as u16,
                    })?;
                let index = self.uconst(u32::from(component));
                let pointer = self.module.access_chain(self.in_float, var, &[index]);
                self.module.load(self.float_ty, pointer)
            }
            (Slot::User { .. }, _) => {
                let var = *self.inputs.get(&slot).ok_or(Error::Attribute {
                    index: 0,
                    address: address as u16,
                })?;
                let ty = self
                    .input_types
                    .get(&slot)
                    .copied()
                    .unwrap_or(self.float_ty);
                let value = self.module.load(ty, var);
                return Ok(if ty == self.uint_ty {
                    value
                } else {
                    self.bitcast(self.uint_ty, value)
                });
            }
            (Slot::VertexIndex | Slot::InstanceIndex | Slot::PrimitiveId, _) => {
                let var = *self.inputs.get(&slot).ok_or(Error::Attribute {
                    index: 0,
                    address: address as u16,
                })?;
                let value = self.module.load(self.uint_ty, var);
                return Ok(if slot == Slot::InstanceIndex {
                    // Guest InstanceId starts at zero; Vulkan InstanceIndex
                    // includes the draw's firstInstance, also used by fetch.
                    let base = *self
                        .inputs
                        .get(&Slot::BaseInstance)
                        .ok_or(Error::Attribute {
                            index: 0,
                            address: address as u16,
                        })?;
                    let base = self.module.load(self.uint_ty, base);
                    spv_binary!(self.module, OpISub, self.uint_ty, value, base)
                } else {
                    value
                });
            }
            (Slot::FrontFacing, _) => {
                let var = *self.inputs.get(&slot).ok_or(Error::Attribute {
                    index: 0,
                    address: address as u16,
                })?;
                let bit = self.module.load(self.bool_ty, var);
                return Ok(self.module.select(self.uint_ty, bit, self.one, self.zero));
            }
            _ if self.native.is_some() => {
                return Err(Error::Attribute {
                    index: self.native.as_ref().unwrap().site as usize / 16,
                    address: address as u16,
                });
            }
            _ => return Ok(self.zero),
        };
        Ok(self.bitcast(self.uint_ty, float))
    }

    pub(super) fn write_attr(&mut self, address: u32, value: u32) -> Result<(), Error> {
        let Some(slot) = attribute::slot(address) else {
            if self.native.is_some() {
                return Err(Error::Attribute {
                    index: self.native.as_ref().unwrap().site as usize / 16,
                    address: address as u16,
                });
            }
            return Ok(());
        };
        match slot {
            Slot::ShadingRate => {
                let variable = *self.outputs.get(&slot).ok_or(Error::Attribute {
                    index: 0,
                    address: address as u16,
                })?;
                let value = self.native_map_rate(value)?;
                self.module.store(variable, value);
            }
            Slot::Position(component) => {
                let position = self.position.ok_or(Error::Attribute {
                    index: 0,
                    address: address as u16,
                })?;
                let float = self.bitcast(self.float_ty, value);
                self.store_position(position, u32::from(component), float);
            }
            Slot::PointSize | Slot::User { .. } => {
                let var = *self.outputs.get(&slot).ok_or(Error::Attribute {
                    index: 0,
                    address: address as u16,
                })?;
                let float = self.bitcast(self.float_ty, value);
                self.module.store(var, float);
            }
            _ if self.native.is_some() => {
                return Err(Error::Attribute {
                    index: self.native.as_ref().unwrap().site as usize / 16,
                    address: address as u16,
                });
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn special(&mut self, id: u32) -> Result<u32, Error> {
        if matches!(id, 17 | 29)
            && self
                .native
                .as_ref()
                .is_some_and(|n| n.vertex_stage.is_some())
        {
            return self.native_vertex_special(id);
        }
        match id {
            0 | 56..=60 => {
                let lane = self.native_lane();
                if id == 0 {
                    return Ok(lane);
                }
                let shifted = spv_shift!(
                    self.module,
                    OpShiftLeftLogical,
                    self.uint_ty,
                    self.one,
                    lane
                );
                if id == 56 {
                    return Ok(shifted);
                }
                let lt = spv_binary!(self.module, OpISub, self.uint_ty, shifted, self.one);
                let le = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, lt, shifted);
                Ok(match id {
                    57 => lt,
                    58 => le,
                    59 => spv_unary!(self.module, OpNot, self.uint_ty, le),
                    _ => spv_unary!(self.module, OpNot, self.uint_ty, lt),
                })
            }
            19 => {
                let var = self.builtins.get(&23).copied().ok_or(Error::Mode {
                    index: 0,
                    opcode: 0,
                })?;
                let bit = self.module.load(self.bool_ty, var);
                Ok(self.module.select(self.uint_ty, bit, self.one, self.zero))
            }
            33 | 34 | 35 => self.vec_lane(27, id - 33),
            37 | 38 | 39 => self.vec_lane(26, id - 37),
            32 => self.packed_tid(),
            132 if self.native.is_some() => {
                if self.stage != Stage::Fragment {
                    return Err(Error::Mode {
                        index: 0,
                        opcode: 132,
                    });
                }
                let rate = self.builtin_uint(4444);
                let mask = self.uconst(3);
                let two = self.uconst(2);
                let width = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, rate, two);
                let width = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, width, mask);
                let height = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, rate, mask);
                let width = spv_shift!(
                    self.module,
                    OpShiftLeftLogical,
                    self.uint_ty,
                    self.one,
                    width
                );
                let height = spv_shift!(
                    self.module,
                    OpShiftLeftLogical,
                    self.uint_ty,
                    self.one,
                    height
                );
                let eight = self.uconst(8);
                let sixteen = self.uconst(16);
                let width = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, width, eight);
                let height = spv_shift!(
                    self.module,
                    OpShiftLeftLogical,
                    self.uint_ty,
                    height,
                    sixteen
                );
                Ok(spv_binary!(
                    self.module,
                    OpBitwiseOr,
                    self.uint_ty,
                    width,
                    height
                ))
            }
            132 => Ok(self.uconst(0x0001_0100)),
            _ if self.native.is_some() => Err(Error::Mode {
                index: self.native.as_ref().unwrap().site as usize / 16,
                opcode: id,
            }),
            _ => Ok(self.zero),
        }
    }

    pub(super) fn builtin_uint(&mut self, builtin: u32) -> u32 {
        let Some(var) = self.builtins.get(&builtin).copied() else {
            return self.zero;
        };
        self.module.load(self.uint_ty, var)
    }

    pub(super) fn vec_lane(&mut self, builtin: u32, lane: u32) -> Result<u32, Error> {
        let var = self.builtins.get(&builtin).copied().ok_or(Error::Mode {
            index: 0,
            opcode: 0,
        })?;
        let loaded = self.module.load(self.vec3u, var);
        Ok(self.module.extract(self.uint_ty, loaded, lane))
    }

    pub(super) fn packed_tid(&mut self) -> Result<u32, Error> {
        let x = self.vec_lane(27, 0)?;
        let y = self.vec_lane(27, 1)?;
        let z = self.vec_lane(27, 2)?;
        let sixteen = self.uconst(16);
        let twenty_six = self.uconst(26);
        let y = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, y, sixteen);
        let z = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, z, twenty_six);
        let xy = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, x, y);
        Ok(spv_binary!(self.module, OpBitwiseOr, self.uint_ty, xy, z))
    }

    /// Components of a vertex varying the entry does not store unconditionally.
    ///
    /// Guest hardware supplies `(0, 0, 0, 1)` for an unwritten word of a
    /// vector that this shader does store. Perspective IPA multiplies that
    /// default W by FragCoord.w, which is the interpolated inverse clip W.
    /// A component the entry already stores needs no earlier write.
    pub(super) fn varying_defaults(
        module: &mut Module,
        outputs: &mut BTreeMap<Slot, u32>,
        out_float: u32,
        instructions: &[Inst],
        stage: Stage,
        entry_end: usize,
    ) -> Vec<(u32, u8)> {
        if stage != Stage::Vertex {
            return Vec::new();
        }
        let mut touched = BTreeSet::new();
        let mut defined = BTreeSet::new();
        for (index, inst) in instructions.iter().enumerate() {
            let Inst::AttrStore {
                address,
                count,
                guard,
                ..
            } = *inst
            else {
                continue;
            };
            for lane in 0..count {
                let Some(Slot::User {
                    location,
                    component,
                }) = attribute::slot(address + u32::from(lane) * 4)
                else {
                    continue;
                };
                touched.insert(location);
                if index < entry_end && guard.is_always() {
                    defined.insert((location, component));
                }
            }
        }
        let mut defaults = Vec::new();
        for location in touched {
            for component in 0..4u8 {
                if defined.contains(&(location, component)) {
                    continue;
                }
                let slot = Slot::User {
                    location,
                    component,
                };
                scalar_io(
                    module,
                    outputs,
                    slot,
                    out_float,
                    StorageClass::Output,
                    location,
                    component,
                );
                defaults.push((outputs[&slot], component));
            }
        }
        defaults
    }

    pub(super) fn store_position(&mut self, position: u32, component: u32, value: u32) {
        let index = self.uconst(component);
        let pointer = self
            .module
            .access_chain(self.out_float, position, &[self.index0, index]);
        self.module.store(pointer, value);
    }
}
