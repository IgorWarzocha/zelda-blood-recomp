//! Linear-byte ISBE reads and writes for a task or mesh stage.
use super::*;
use crate::instruction::Word;

impl Gen {
    fn native_linear_mesh_group(&mut self, mesh: &State) -> u32 {
        let id = self.module.load(self.vec3u, mesh.group);
        let size = self.module.load(self.vec3u, mesh.groups);
        let x = self.module.extract(self.uint_ty, id, 0);
        let y = self.module.extract(self.uint_ty, id, 1);
        let z = self.module.extract(self.uint_ty, id, 2);
        let sx = self.module.extract(self.uint_ty, size, 0);
        let sy = self.module.extract(self.uint_ty, size, 1);
        let z = spv_binary!(self.module, OpIMul, self.uint_ty, z, sy);
        let yz = spv_binary!(self.module, OpIAdd, self.uint_ty, y, z);
        let yz = spv_binary!(self.module, OpIMul, self.uint_ty, yz, sx);
        spv_binary!(self.module, OpIAdd, self.uint_ty, x, yz)
    }

    pub(in crate::emit::native) fn native_stage_buffer(&mut self, word: Word) -> Result<(), Error> {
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
        let address = spv_binary!(self.module, OpIAdd, self.uint_ty, base, offset);
        let two = self.uconst(2);
        let index = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, address, two);
        let (variable, storage, count, index) = if region == 0 && write {
            if mesh.info.task {
                return Err(self.native_mode(word));
            }
            if wide {
                if word.bits(24, 8) != 255 || word.bits(40, 24) != 3 || word.bits(78, 1) != 0 {
                    return Err(self.native_mode(word));
                }
                (mesh.count, StorageClass::Workgroup, 1, self.zero)
            } else {
                (
                    mesh.map,
                    StorageClass::Workgroup,
                    mesh.info.map_words(),
                    address,
                )
            }
        } else if mesh.info.task || !output {
            (
                mesh.payload,
                StorageClass::TaskPayloadWorkgroupEXT,
                mesh.info.payload_words,
                index,
            )
        } else {
            (
                mesh.attributes,
                StorageClass::Workgroup,
                mesh.info.attribute_words(),
                index,
            )
        };
        let input_group = !write && !output && mesh.info.task;
        let group_override = !write && !output && !mesh.info.task;
        let data = word.bits(if write { 32 } else { 16 }, 8) as u8;
        if input_group {
            let group = self.native_linear_mesh_group(&mesh);
            let first = self.native_root32(83);
            let group = spv_binary!(self.module, OpIAdd, self.uint_ty, group, first);
            let group = if wide {
                group
            } else {
                let mask = self.uconst(3);
                let lane = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, address, mask);
                let three = self.uconst(3);
                let shift = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, lane, three);
                let value =
                    spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, group, shift);
                let mask = self.uconst(255);
                spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, value, mask)
            };
            if data != 255 {
                self.module.store(self.regs[data as usize], group);
            }
            return Ok(());
        }
        let bound = self.uconst(count);
        let valid = spv_binary!(self.module, OpULessThan, self.bool_ty, index, bound);
        let body = self.module.id();
        let merged = self.module.id();
        self.module.selection_merge(merged);
        if self.native_fault_reporting() {
            let fault = self.module.id();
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
        } else {
            self.module.branch_cond(valid, body, merged);
        }
        self.module.label_id(body);
        if write {
            let value = self.reg(data);
            let value = if wide {
                value
            } else {
                let mask = self.uconst(255);
                spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, value, mask)
            };
            if region == 3 && !wide {
                return Err(self.native_mode(word));
            }
            let pointer = self.mesh_pointer(variable, index, storage);
            self.coherent_store(pointer, value, storage);
        } else {
            let mut value = self.mesh_read(variable, index, storage);
            if group_override {
                let mut group = self.native_linear_mesh_group(&mesh);
                if !mesh.info.paired_task {
                    let first = self.native_root32(83);
                    group = spv_binary!(self.module, OpIAdd, self.uint_ty, group, first);
                }
                let zero = spv_binary!(self.module, OpIEqual, self.bool_ty, address, self.zero);
                value = self.module.select(self.uint_ty, zero, group, value);
            }
            if !wide {
                let mask = self.uconst(3);
                let lane = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, address, mask);
                let three = self.uconst(3);
                let shift = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, lane, three);
                value = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, value, shift);
                let mask = self.uconst(255);
                value = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, value, mask);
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
