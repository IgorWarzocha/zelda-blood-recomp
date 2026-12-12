//! One immutable descriptor-domain proof for the existing guarded source arm.
use super::*;

pub(in crate::emit) struct Qualified {
    pub valid: u32,
    pub all_static: bool,
    domain: Domain,
}

pub(in crate::emit::native) struct Domain {
    extents: [u32; CBUF_COUNT],
    source_loads: Vec<u32>,
}

impl Gen {
    pub(in crate::emit) fn native_constant_domain(
        &mut self,
        source_bytes: u32,
        uses: &[ConstantUse],
        source_loads: &[u32],
    ) -> Qualified {
        let mut extents = [0; CBUF_COUNT];
        for usage in uses {
            if let Some(extent) = extents.get_mut(usize::from(usage.bank)) {
                *extent = usage.minimum_bytes;
            }
        }
        extents[1] = extents[1].max(source_bytes);
        let domain = Domain {
            extents,
            source_loads: source_loads.to_vec(),
        };
        let qualified_mask = self.native.as_ref().unwrap().qualified_constant_banks;
        let zero = self.native_u64(0);
        let mask = self.native_u64(3);
        let address_ty = self.native.as_ref().unwrap().uint64;
        let mut valid = self.true_id;
        let mut all_static = true;
        for (bank, &bytes) in domain.extents.iter().enumerate() {
            if bytes == 0 {
                continue;
            }
            if (qualified_mask & (1u32 << bank)) != 0 {
                continue;
            }
            all_static = false;
            let bank = self.uconst(bank as u32);
            let (physical, size) = self.native_cbuf_descriptor(bank);
            let bytes = self.uconst(bytes);
            let enough = spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, size, bytes);
            let low = spv_binary!(self.module, OpBitwiseAnd, address_ty, physical, mask);
            let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, low, zero);
            let admitted = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, enough, aligned);
            valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, valid, admitted);
        }
        // Only descriptor snapshots are inspected. Failure neither reads guest
        // bytes nor reports a fault; the original source arm still owns both.
        Qualified {
            valid,
            all_static,
            domain,
        }
    }

    /// Called only in the true branch of this proof's draw-uniform guard.
    pub(in crate::emit) fn native_constant_domain_enter(&mut self, proof: Qualified) {
        self.native.as_mut().unwrap().constant_domain = Some(proof.domain);
    }

    /// Enter the host-qualified static extent domain for structured and
    /// dispatch flows (`C0`, aligned `C1`, `C2`, non-Geometry `C17`, plus
    /// host-verified user banks `C3..user_cbuf_end`) gated per-bank by
    /// `qualified_constant_banks`.
    pub(in crate::emit) fn native_static_constant_domain_enter(
        &mut self,
        guest: &Guest,
        constants: &[ConstantUse],
    ) {
        let Some(native) = self.native.as_ref() else {
            return;
        };
        let qualified_mask = native.qualified_constant_banks;
        if qualified_mask == 0 {
            return;
        }
        let user_cbuf_end = match guest.stage {
            Stage::Geometry => 18,
            _ => 17,
        };
        let mut extents = [0u32; CBUF_COUNT];
        for usage in constants {
            let bank = usize::from(usage.bank);
            if bank >= CBUF_COUNT || (qualified_mask & (1u32 << bank)) == 0 {
                continue;
            }
            let bytes = match bank {
                0 => {
                    if guest.stage == Stage::Compute {
                        0x800
                    } else {
                        0x1000
                    }
                }
                1 if guest.info.constants_bytes != 0 && guest.info.constants_offset % 4 == 0 => {
                    guest.info.constants_bytes
                }
                2 if guest.stage != Stage::Compute => 0x568,
                17 if guest.stage != Stage::Geometry => 256,
                b if b >= 3 && b < user_cbuf_end => usage.minimum_bytes,
                _ => 0,
            };
            if let Some(slot) = extents.get_mut(bank) {
                *slot = (*slot).max(bytes);
            }
        }
        if extents.iter().any(|&bytes| bytes != 0) {
            self.native.as_mut().unwrap().constant_domain = Some(Domain {
                extents,
                source_loads: Vec::new(),
            });
        }
    }

    pub(in crate::emit) fn native_constant_domain_leave(&mut self) {
        if let Some(native) = self.native.as_mut() {
            native.constant_domain = None;
        }
    }

    pub(super) fn native_qualified_cbuf(
        &mut self,
        bank: u32,
        byte: u32,
        bytes: u32,
    ) -> Option<u32> {
        if !matches!(bytes, 1 | 2 | 4) {
            return None;
        }
        // Keep the actual load at its original reached PC. The proof lends
        // extent, aligned base and literal offset only, never a guest value.
        let offset = self.native_cbuf_proved_offset(bank, byte, bytes, bytes)?;
        let address = self.native_cbuf_address(bank, offset);
        Some(self.native_cbuf_scalar_read(bank, address, bytes))
    }

    pub(in crate::emit::native) fn native_cbuf_proved_offset(
        &self,
        bank: u32,
        byte: u32,
        width: u32,
        alignment: u32,
    ) -> Option<u32> {
        let domain = self.native.as_ref()?.constant_domain.as_ref()?;
        let bank = usize::try_from(self.uint_literal(bank)?).ok()?;
        let offset = self.uint_literal(byte)?;
        let extent = *domain.extents.get(bank)?;
        (offset % alignment == 0 && offset.checked_add(width)? <= extent).then_some(offset)
    }

    pub(super) fn native_cbuf_address(&mut self, bank: u32, offset: u32) -> u32 {
        let (physical, _) = self.native_cbuf_descriptor(bank);
        let offset = self.native_u64(u64::from(offset));
        self.native_add(physical, offset)
    }

    pub(super) fn native_qualified_source_word(&mut self, byte: u32, site: u32) -> Option<u32> {
        let domain = self.native.as_ref()?.constant_domain.as_ref()?;
        domain.source_loads.binary_search(&site).ok()?;
        let bank = self.one;
        let (physical, _) = self.native_cbuf_descriptor(bank);
        let byte = self.native_widen(byte);
        let address = self.native_add(physical, byte);
        // The retained source proof supplies the exact executed indexed
        // domain, including no-wrap and alignment. Read the real C1 word at
        // this PC, but do not regenerate the scalar load's failure arm.
        Some(self.native_cbuf_scalar_read(bank, address, 4))
    }
}
