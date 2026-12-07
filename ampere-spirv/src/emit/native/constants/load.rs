//! Native constant-load decoding and atomic register publication.
use super::*;
use crate::instruction::Word;

impl Gen {
    pub(in crate::emit::native) fn native_constant_load(
        &mut self,
        word: Word,
    ) -> Result<(), Error> {
        let uniform = word.opcode() != 0xb82;
        let kind = word.bits(73, 3);
        let mode = if uniform { 0 } else { word.bits(78, 2) };
        if kind > 5 || !matches!(mode, 0 | 2) || (uniform && matches!(kind, 1 | 3)) {
            return Err(self.native_mode(word));
        }
        let signed_imm = word.bits(38, 16) as i16 as i32;
        let base_zero = mode == 0
            && signed_imm >= 0
            && if word.opcode() == 0xb82 {
                word.bits(24, 8) == 255
            } else if word.opcode() == 0xabb {
                word.bits(24, 6) == 63
            } else {
                false
            };
        let indexed = word.opcode() != 0xab9 && !base_zero;
        let destination = word.bits(16, 8);
        let components = if kind == 5 { 2 } else { 1 };
        let bytes = if kind < 2 {
            1
        } else if kind < 4 {
            2
        } else {
            4
        };
        if destination != if uniform { 63 } else { 255 }
            && destination + components > if uniform { 63 } else { 255 }
        {
            return Err(self.native_mode(word));
        }
        let base = if !indexed {
            self.zero
        } else if uniform {
            self.native_uniform(word.bits(24, 6))
        } else {
            self.reg(word.bits(24, 8) as u8)
        };
        let offset = if word.opcode() == 0xab9 {
            word.bits(38, 16)
        } else {
            signed_imm as u32
        };
        let address = if indexed {
            self.uint_offset(base, offset)
        } else {
            self.uconst(offset)
        };
        let site = self.native.as_ref().unwrap().site;
        if matches!(word.opcode(), 0xb82 | 0xabb)
            && word.bits(54, 5) == 1
            && kind == 4
            && mode == 0
            && let Some(value) = self.native_qualified_source_word(address, site)
        {
            let dest = if uniform {
                Dest::Ur(destination as u8)
            } else {
                Dest::Reg(destination as u8)
            };
            self.write(dest, value, Guard::always());
            return Ok(());
        }
        let static_bank = word.bits(54, 5);
        let user_zero_bound = mode == 0
            && self.native.as_ref().is_some_and(|n| {
                n.fault_capture.is_none()
                    && n.user_cbuf_end > 3
                    && (3..n.user_cbuf_end).contains(&static_bank)
            });
        let vector_done = if components > 1 {
            let (bank, byte) = self.native_cbuf_coordinates(address, static_bank, mode == 2);
            let vector = self.native_cbuf_vector_begin(bank, byte, components, mode == 2);
            self.native_constant_write(destination, uniform, vector.values);
            let Some((slow, done)) = vector.fallback else {
                return Ok(());
            };
            self.module.branch(done);
            self.module.label_id(slow);
            if user_zero_bound && components == 2 {
                // Fast vector failed (`!(size >= 8 && byte <= size - 8 && aligned)`):
                // on a user bank, word 1 is always out-of-bounds (returns 0 with no
                // separate fault beyond word 0's misalignment or empty-bank fault).
                let word0 = self.native_cbuf_typed(bank, byte, site, 4);
                self.native_constant_write(destination, uniform, vec![word0, self.zero]);
                self.module.branch(done);
                self.module.label_id(done);
                return Ok(());
            }
            Some(done)
        } else {
            None
        };
        let mut values = Vec::new();
        for component in 0..components {
            let byte = if indexed {
                self.uint_offset(address, component * 4)
            } else {
                self.uconst(offset.wrapping_add(component * 4))
            };
            let (bank, byte) = self.native_cbuf_coordinates(byte, word.bits(54, 5), mode == 2);
            let value = self.native_cbuf_typed(bank, byte, site, bytes);
            values.push(if matches!(kind, 1 | 3) {
                self.sign_extend(value, bytes as u8)
            } else {
                value
            });
        }
        self.native_constant_write(destination, uniform, values);
        if let Some(done) = vector_done {
            self.module.branch(done);
            self.module.label_id(done);
        }
        Ok(())
    }

    fn native_constant_write(&mut self, destination: u32, uniform: bool, values: Vec<u32>) {
        for (component, value) in values.into_iter().enumerate() {
            self.write(
                if uniform {
                    Dest::Ur(destination as u8 + component as u8)
                } else {
                    Dest::Reg(destination as u8 + component as u8)
                },
                value,
                Guard::always(),
            );
        }
    }
}
