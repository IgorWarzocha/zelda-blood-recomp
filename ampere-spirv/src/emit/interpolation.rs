//! Guest interpolation planes and host fragment-input qualification.
use super::*;
use rspirv2::core::operands::Decoration;

impl Gen {
    fn interpolation_mode(&self, slot: Slot) -> u8 {
        if let Slot::User {
            location,
            component,
        } = slot
        {
            (self.fragment_interpolation[usize::from(location)] >> (component * 2)) & 3
        } else {
            0
        }
    }

    pub(super) fn configure_interpolation(&mut self, instructions: &[Inst]) {
        if self.stage != Stage::Fragment {
            return;
        }
        let frag_interp = self.fragment_interpolation;
        let mut qualifiers = BTreeMap::new();
        let mut record_slot = |slot: Slot, flat: bool, centroid: bool| {
            let mode = self.interpolation_mode(slot);
            let entry = qualifiers.entry(slot).or_insert((false, false));
            entry.0 |= flat || mode == 1;
            entry.1 |= centroid;
            if !flat && mode == 2 {
                builtin_var(
                    &mut self.module,
                    &mut self.inputs,
                    "frag",
                    self.uint_ty,
                    self.bool_ty,
                    self.vec2,
                    self.vec4,
                    rspirv2::core::operands::BuiltIn::FragCoord,
                    4,
                );
            }
        };
        for instruction in instructions {
            if let Inst::Ipa {
                address,
                index,
                flat,
                centroid,
                ..
            } = *instruction
            {
                if let Some(slot @ Slot::User { .. }) = attribute::slot(address) {
                    record_slot(slot, flat, centroid);
                }
                if index.is_some() {
                    for location in 0..32u8 {
                        let modes = frag_interp[usize::from(location)];
                        for component in 0..4u8 {
                            if (modes >> (component * 2)) & 3 == 0 {
                                continue;
                            }
                            let slot_addr =
                                0x80 + u32::from(location) * 16 + u32::from(component) * 4;
                            if slot_addr >= address {
                                record_slot(
                                    Slot::User {
                                        location,
                                        component,
                                    },
                                    flat,
                                    centroid,
                                );
                            }
                        }
                    }
                }
            }
        }
        for (slot, (flat, centroid)) in qualifiers {
            let Some(&variable) = self.inputs.get(&slot) else {
                continue;
            };
            if flat {
                self.module.decorate(variable, Decoration::Flat);
            } else {
                if self.interpolation_mode(slot) == 3 {
                    self.module.decorate(variable, Decoration::NoPerspective);
                }
                if centroid {
                    self.module.decorate(variable, Decoration::Centroid);
                }
            }
        }
    }

    pub(super) fn read_interpolated_attr(
        &mut self,
        stage: Stage,
        address: u32,
        flat: bool,
    ) -> Result<u32, Error> {
        let value = self.read_attr(stage, address, true)?;
        if stage != Stage::Fragment || flat {
            return Ok(value);
        }
        let Some(slot @ Slot::User { .. }) = attribute::slot(address) else {
            return Ok(value);
        };
        if self.interpolation_mode(slot) != 2 {
            return Ok(value);
        }
        // Vulkan supplies the divided varying; IPA.PASS exposes its numerator.
        // Guest code applies its own reciprocal-W multiplication afterwards.
        let reciprocal_w = self.read_attr(stage, 0x7c, true)?;
        let reciprocal_w = self.bitcast(self.float_ty, reciprocal_w);
        let value = self.bitcast(self.float_ty, value);
        let value = self.module.fmul(self.float_ty, value, reciprocal_w);
        Ok(self.bitcast(self.uint_ty, value))
    }

    pub(super) fn read_indexed_interpolated_attr(
        &mut self,
        stage: Stage,
        address: u32,
        index: (u8, bool),
        flat: bool,
    ) -> Result<u32, Error> {
        let (reg, uniform) = index;
        let offset = if uniform {
            self.native_uniform(u32::from(reg))
        } else {
            self.reg(reg)
        };
        let base = self.uconst(address);
        let effective = spv_binary!(self.module, OpIAdd, self.uint_ty, base, offset);
        let mut selected = self.zero;
        if stage == Stage::Fragment {
            let mut matched_base = false;
            for location in 0..32u32 {
                let modes = self.fragment_interpolation[location as usize];
                for component in 0..4u32 {
                    if (modes >> (component * 2)) & 3 == 0 {
                        continue;
                    }
                    let slot_addr = 0x80 + location * 16 + component * 4;
                    if slot_addr < address {
                        continue;
                    }
                    if slot_addr == address {
                        matched_base = true;
                    }
                    let candidate = self.read_interpolated_attr(stage, slot_addr, flat)?;
                    let expected = self.uconst(slot_addr);
                    let hit = spv_binary!(self.module, OpIEqual, self.bool_ty, effective, expected);
                    selected = self.module.select(self.uint_ty, hit, candidate, selected);
                }
            }
            if !matched_base {
                let candidate = self.read_interpolated_attr(stage, address, flat)?;
                let hit = spv_binary!(self.module, OpIEqual, self.bool_ty, effective, base);
                selected = self.module.select(self.uint_ty, hit, candidate, selected);
            }
        } else {
            selected = self.read_interpolated_attr(stage, address, flat)?;
        }
        Ok(selected)
    }
}
