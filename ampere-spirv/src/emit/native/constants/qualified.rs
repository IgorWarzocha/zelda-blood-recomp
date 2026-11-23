//! One immutable descriptor-domain proof for the existing guarded source arm.
use super::*;

pub(in crate::emit) struct Qualified {
    pub valid: u32,
    extents: [u32; CBUF_COUNT],
}

impl Gen {
    pub(in crate::emit) fn native_constant_domain(
        &mut self,
        source_bytes: u32,
        uses: &[ConstantUse],
    ) -> Qualified {
        let mut extents = [0; CBUF_COUNT];
        for usage in uses {
            if let Some(extent) = extents.get_mut(usize::from(usage.bank)) {
                *extent = usage.minimum_bytes;
            }
        }
        extents[1] = extents[1].max(source_bytes);
        if self.native.as_ref().unwrap().qualified_constant_domain {
            return Qualified {
                valid: self.true_id,
                extents,
            };
        }
        let zero = self.native_u64(0);
        let mask = self.native_u64(3);
        let address_ty = self.native.as_ref().unwrap().uint64;
        let mut valid = self.true_id;
        for (bank, &bytes) in extents.iter().enumerate() {
            if bytes == 0 {
                continue;
            }
            let bank = self.uconst(bank as u32);
            let (physical, size) = self.native_cbuf_descriptor(bank);
            let present = self.module.with_id(171, self.bool_ty, &[physical, zero]);
            let bytes = self.uconst(bytes);
            let enough = self.module.with_id(174, self.bool_ty, &[size, bytes]);
            let low = self.module.with_id(199, address_ty, &[physical, mask]);
            let aligned = self.module.with_id(170, self.bool_ty, &[low, zero]);
            let admitted = self.module.with_id(167, self.bool_ty, &[present, enough]);
            let admitted = self.module.with_id(167, self.bool_ty, &[admitted, aligned]);
            valid = self.module.with_id(167, self.bool_ty, &[valid, admitted]);
        }
        // Only descriptor snapshots are inspected. Failure neither reads guest
        // bytes nor reports a fault; the original source arm still owns both.
        Qualified { valid, extents }
    }

    /// Called only in the true branch of this proof's draw-uniform guard.
    pub(in crate::emit) fn native_constant_domain_enter(&mut self, proof: Qualified) {
        self.native.as_mut().unwrap().constant_domain = Some(proof.extents);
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
        let extents = self.native.as_ref()?.constant_domain.as_ref()?;
        if !matches!(bytes, 1 | 2 | 4) {
            return None;
        }
        let literal = |id| {
            self.uints
                .iter()
                .find_map(|(&value, &found)| (found == id).then_some(value))
        };
        let bank_index = usize::try_from(literal(bank)?).ok()?;
        let offset = literal(byte)?;
        let extent = *extents.get(bank_index)?;
        if offset % bytes != 0 || offset.checked_add(bytes)? > extent {
            return None;
        }
        let (physical, _) = self.native_cbuf_descriptor(bank);
        let offset = self.native_u64(u64::from(offset));
        let address = self.native_add(physical, offset);
        let n = self.native.as_ref().unwrap();
        let (ty, pointer) = match bytes {
            1 => (n.uint8, n.ptr8),
            2 => (n.uint16, n.ptr16),
            _ => (self.uint_ty, n.ptr32),
        };
        // Keep the actual load at its original reached PC. The proof lends
        // extent, aligned base and literal offset only, never a guest value.
        let word = self.native_cbuf_read(bank, ty, pointer, address, bytes);
        Some(if bytes < 4 {
            self.module.with_id(113, self.uint_ty, &[word])
        } else {
            word
        })
    }
}
