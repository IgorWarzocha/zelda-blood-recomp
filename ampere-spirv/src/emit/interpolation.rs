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
        let mut qualifiers = BTreeMap::new();
        for instruction in instructions {
            if let Inst::Ipa {
                address,
                flat,
                centroid,
                ..
            } = *instruction
                && let Some(slot @ Slot::User { .. }) = attribute::slot(address)
            {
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
}
