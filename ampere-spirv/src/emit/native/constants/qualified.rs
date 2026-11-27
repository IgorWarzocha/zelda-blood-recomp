//! One immutable descriptor-domain proof for the existing guarded source arm.
use super::*;

pub(in crate::emit) struct Qualified {
    pub valid: u32,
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
        if self.native.as_ref().unwrap().qualified_constant_domain {
            return Qualified {
                valid: self.true_id,
                domain,
            };
        }
        let zero = self.native_u64(0);
        let mask = self.native_u64(3);
        let address_ty = self.native.as_ref().unwrap().uint64;
        let mut valid = self.true_id;
        for (bank, &bytes) in domain.extents.iter().enumerate() {
            if bytes == 0 {
                continue;
            }
            if let Some(extent) = self.native.as_ref().unwrap().operands.packed_extent(bank) {
                if bytes as usize > extent {
                    valid = self.false_id;
                }
                continue;
            }
            let bank = self.uconst(bank as u32);
            let (physical, size) = self.native_cbuf_descriptor(bank);
            let bytes = self.uconst(bytes);
            let enough = self.module.with_id(174, self.bool_ty, &[size, bytes]);
            let low = self.module.with_id(199, address_ty, &[physical, mask]);
            let aligned = self.module.with_id(170, self.bool_ty, &[low, zero]);
            let admitted = self.module.with_id(167, self.bool_ty, &[enough, aligned]);
            valid = self.module.with_id(167, self.bool_ty, &[valid, admitted]);
        }
        // Only descriptor snapshots are inspected. Failure neither reads guest
        // bytes nor reports a fault; the original source arm still owns both.
        Qualified { valid, domain }
    }

    /// Called only in the true branch of this proof's draw-uniform guard.
    pub(in crate::emit) fn native_constant_domain_enter(&mut self, proof: Qualified) {
        self.native.as_mut().unwrap().constant_domain = Some(proof.domain);
    }

    pub(in crate::emit) fn native_constant_domain_leave(&mut self) {
        self.native.as_mut().unwrap().constant_domain = None;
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

    pub(super) fn native_cbuf_proved_offset(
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
