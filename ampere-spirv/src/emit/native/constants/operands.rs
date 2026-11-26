//! Fixed operands are addressed directly from this invocation's stage root.
use super::*;

impl Gen {
    pub(super) fn native_packed_operand(&self, bank: u32, byte: u32) -> Option<(usize, u32)> {
        let slot = self.uint_literal(bank)? as usize;
        self.native.as_ref()?.operands.packed_extent(slot)?;
        Some((slot, self.uint_literal(byte)?))
    }

    pub(super) fn native_operand_address(
        &mut self,
        slot: usize,
        byte: u32,
        bytes: u32,
    ) -> Option<u32> {
        let n = self.native.as_ref()?;
        let root = n.root;
        let at = n.operands.location(slot, byte as usize, bytes as usize)?;
        let offset = self.native_u64(at as u64);
        Some(self.native_add(root, offset))
    }

    pub(super) fn native_packed_scalar(
        &mut self,
        slot: usize,
        byte: u32,
        bank: u32,
        site: u32,
        bytes: u32,
    ) -> u32 {
        if byte.is_multiple_of(bytes)
            && let Some(at) = self.native_operand_address(slot, byte, bytes)
        {
            return self.native_cbuf_scalar_read(bank, at, bytes);
        }
        let byte = self.uconst(byte);
        let address = self.native_pair(byte, bank);
        self.native_fault(address, bytes, ACCESS_READ | ACCESS_CONSTANT, site);
        self.zero
    }
}
