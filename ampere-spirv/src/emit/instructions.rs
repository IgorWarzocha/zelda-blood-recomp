//! Typed decode-result dispatch and instruction-side effects.
use super::*;
use rspirv2::core::inst::OpMemoryBarrier;
use rspirv2::operand::{IdMemorySemantics, IdRef, IdScope};

impl Gen {
    /// Emit one instruction or a native region. The caller supplies
    /// the contiguous instruction count within the same legal-entry region.
    pub(super) fn guest_instruction(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        index: usize,
        available: usize,
    ) -> Result<usize, Error> {
        if let Some(native) = &mut self.native {
            native.site = index as u32 * 16;
            native.instruction = Some(guest.words[index]);
        }
        if self.shared_load_barrier.contains(&index) {
            self.subgroup_shared_barrier();
        }
        if self.fragment_uniform_entry
            && available >= 2
            && guest.words[index].opcode() == 0xb60
            && self.native_texture_pair(instructions, index)?
        {
            return Ok(2);
        }
        if guest.stage == Stage::Vertex && guest.words[index].opcode() == 0x3c2 && available > 1 {
            let consumed = self.native_vertex_r2ur_region(instructions, index, available);
            if consumed != 0 {
                return Ok(consumed);
            }
        }
        if guest.words[index].opcode() == 0x23c {
            let consumed =
                self.native_cooperative_hmma_region(guest, instructions, index, available)?;
            if consumed != 0 {
                return Ok(consumed);
            }
        }
        self.inst(guest.stage, &instructions[index])?;
        Ok(1)
    }

    pub(super) fn unconditional_inst(&mut self, stage: Stage, inst: &Inst) -> Result<(), Error> {
        if self
            .native
            .as_ref()
            .is_some_and(|n| n.vertex_stage.is_some())
            && matches!(inst, Inst::AttrLoad { .. } | Inst::AttrStore { .. })
        {
            return self.native_vertex_attribute();
        }
        match *inst {
            Inst::Native { word, guard } => self.native_instruction(word, guard)?,
            Inst::ZeroRegs { dest, count, guard } => {
                if dest != 255 {
                    for lane in 0..count {
                        self.write(Dest::Reg(dest + lane), self.zero, guard);
                    }
                }
            }
            Inst::Nop
            | Inst::Exit { .. }
            | Inst::Kill { .. }
            | Inst::Branch { .. }
            | Inst::Indirect { .. } => {}
            Inst::Barrier => {
                let scope = self.uconst(1);
                let semantics = self.memory_semantics(0x100 | 0x40 | 0x800 | 0x8);
                self.module.emit(OpMemoryBarrier {
                    memory: IdScope::from(scope),
                    semantics: IdMemorySemantics::from(semantics),
                });
            }
            Inst::Alu {
                dest,
                op,
                a,
                b,
                c,
                scale,
                sat,
                guard,
            } => {
                let value = self.alu(op, a, b, c, scale, sat)?;
                self.write(dest, value, guard);
            }
            Inst::SetPred {
                dest,
                second,
                uniform,
                floating,
                cmp,
                a,
                b,
                signed,
                combine,
                input,
                ex,
                guard: _,
            } => {
                let bit = match ex {
                    Some(low) => {
                        let low = self.guard(low);
                        self.compare_ex(signed, cmp, a, b, low)?
                    }
                    None => self.compare(floating, signed, cmp, a, b)?,
                };
                let input = self.guard(input);
                for (target, invert) in [(dest, false), (second, true)] {
                    if target == 7 {
                        continue;
                    }
                    let value = if invert {
                        spv_unary!(self.module, OpLogicalNot, self.bool_ty, bit)
                    } else {
                        bit
                    };
                    let combined = match combine {
                        0 => spv_binary!(self.module, OpLogicalAnd, self.bool_ty, value, input),
                        1 => spv_binary!(self.module, OpLogicalOr, self.bool_ty, value, input),
                        _ => {
                            spv_binary!(self.module, OpLogicalNotEqual, self.bool_ty, value, input)
                        }
                    };
                    let pointer = if uniform {
                        self.upreds[target as usize]
                    } else {
                        self.preds[target as usize]
                    };
                    self.store(pointer, combined);
                }
            }
            Inst::Sel {
                dest,
                floating,
                cond,
                a,
                b,
                guard,
            } => {
                let cond = self.guard(cond);
                let mut left = self.operand(a, floating)?;
                let mut right = self.operand(b, floating)?;
                if floating {
                    left = self.bitcast(self.float_ty, left);
                    right = self.bitcast(self.float_ty, right);
                }
                let ty = if floating {
                    self.float_ty
                } else {
                    self.uint_ty
                };
                let value = self.module.select(ty, cond, left, right);
                let value = if floating {
                    self.bitcast(self.uint_ty, value)
                } else {
                    value
                };
                self.write(dest, value, guard);
            }
            Inst::Mem {
                store,
                data,
                addr,
                offset,
                bytes,
                signed,
                words,
                guard,
            } => {
                self.memory(store, data, addr, offset, bytes, signed, words, guard)?;
            }
            Inst::Tex {
                dest,
                index,
                index_reg,
                dim,
                regs,
                mask,
                guard,
            } => {
                self.tex(dest, index, index_reg, dim, regs, mask, guard)?;
            }
            Inst::Ipa {
                dest,
                address,
                index,
                flat,
                guard,
                ..
            } => {
                let value = if let Some(index) = index {
                    self.read_indexed_interpolated_attr(stage, address, index, flat)?
                } else {
                    self.read_interpolated_attr(stage, address, flat)?
                };
                self.write(Dest::Reg(dest), value, guard);
            }
            Inst::AttrLoad {
                dest,
                address,
                count,
                guard,
            } => {
                for lane in 0..count {
                    let value = self.read_attr(stage, address + u32::from(lane) * 4, true)?;
                    self.write(Dest::Reg(dest.wrapping_add(lane)), value, guard);
                }
            }
            Inst::AttrStore {
                src,
                address,
                count,
                guard,
            } => {
                if guard.is_always() {
                    for lane in 0..count {
                        let value = if src == 255 {
                            self.zero
                        } else {
                            self.reg(src.wrapping_add(lane))
                        };
                        self.write_attr(address + u32::from(lane) * 4, value)?;
                    }
                }
            }
            Inst::Plop {
                dest,
                lut,
                sources,
                guard,
            } => self.plop(dest, lut, sources, guard)?,
            Inst::Ldc {
                dest,
                addr,
                bank,
                offset,
                words,
                flat,
                guard,
            } => {
                self.ldc(dest, addr, bank, offset, words, flat, guard)?;
            }
            Inst::CBufLoad {
                dest,
                bank,
                byte,
                words,
                index,
                guard,
            } => {
                for word in 0..words {
                    let value = match index {
                        Some(reg) => self.cbuf_indexed(bank, byte / 4 + u32::from(word), reg)?,
                        None => self.cbuf_word(bank, byte / 4 + u32::from(word))?,
                    };
                    self.write(Dest::Ur(dest.wrapping_add(word)), value, guard);
                }
            }
            Inst::Atom {
                dest,
                data,
                addr,
                offset,
                one,
                guard,
            } => self.atom(dest, data, addr, offset, one, guard)?,
            Inst::Match { src, pred, guard } => self.warp_match(src, pred, guard)?,
            Inst::Transpose { dest, src, guard } => self.transpose(dest, src, guard)?,
            Inst::Swz {
                dest,
                a,
                b,
                lanes,
                guard,
            } => self.swz(dest, a, b, lanes, guard)?,
            Inst::Prmt {
                dest,
                a,
                c,
                selector,
                uniform,
                guard,
            } => self.prmt(dest, a, c, selector, uniform, guard)?,
            Inst::TexSize { dest, index, guard } => self.tex_size(dest, index, guard)?,
            Inst::Gather {
                dest,
                index,
                x,
                y,
                component,
                guard,
            } => {
                self.gather(dest, index, x, y, component, guard)?;
            }
            Inst::QueryLod {
                dest,
                index,
                coords,
                count,
                guard,
            } => {
                self.query_lod(dest, index, coords, count, guard)?;
            }
            Inst::TexGrad {
                dest,
                index,
                coords,
                deriv,
                count,
                mask,
                guard,
            } => {
                self.tex_grad(dest, index, coords, deriv, count, mask, guard)?;
            }
            Inst::Fetch {
                dest,
                index,
                coords,
                count,
                mask,
                guard,
            } => {
                self.fetch(dest, index, coords, count, mask, guard)?;
            }
            Inst::R2p {
                src,
                mask,
                byte,
                guard,
            } => self.r2p(src, mask, byte, guard)?,
            Inst::P2r {
                dest,
                src,
                mask,
                byte,
                uniform,
                guard,
            } => {
                self.p2r(dest, src, mask, byte, uniform, guard)?;
            }
            Inst::Vote {
                dest,
                pred,
                op,
                guard,
            } => self.vote(dest, pred, op, guard)?,
            Inst::Local {
                store,
                data,
                addr,
                offset,
                bytes,
                signed,
                words,
                guard,
            } => {
                self.local_mem(store, data, addr, offset, bytes, signed, words, guard)?;
            }
            Inst::Shuffle {
                dest,
                src,
                lane,
                lane_reg,
                guard,
            } => {
                let value = self.reg(src);
                let lane = match lane_reg {
                    Some(reg) => self.reg(reg),
                    None => self.uconst(lane),
                };
                let scope = self.uconst(3);
                let shuffled = spv_result!(self.module, OpGroupNonUniformShuffle, self.uint_ty, execution: IdScope::from(scope), value: IdRef::from(value), invocation_id: IdRef::from(lane));
                self.write(Dest::Reg(dest), shuffled, guard);
            }
            Inst::Special { dest, id, guard } => {
                let value = self.special(id)?;
                self.write(dest, value, guard);
            }
        }
        Ok(())
    }
}
