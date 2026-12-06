//! 2-level page table address translation and permission-checked resolution.
use super::*;

impl Gen {
    /// Translate a guest VA through the 2-level page table. A miss or permission
    /// failure reports an observable guest fault and returns zero.
    pub(in crate::emit) fn native_resolve(
        &mut self,
        guest: u32,
        bytes: u32,
        access: u32,
        site: u32,
    ) -> u32 {
        self.native_find_span(guest, bytes, access, site, true)
    }

    pub(in crate::emit) fn native_find_span(
        &mut self,
        guest: u32,
        bytes: u32,
        access: u32,
        site: u32,
        fault: bool,
    ) -> u32 {
        let physical = self.native_page_table_resolve(guest, bytes, access);
        if fault && self.native_fault_reporting() {
            let zero = self.native_u64(0);
            let missing = spv_binary!(self.module, OpIEqual, self.bool_ty, physical, zero);
            let failed = self.module.id();
            let merge = self.module.id();
            self.module.selection_merge(merge);
            self.module.branch_cond(missing, failed, merge);
            self.module.label_id(failed);
            self.native_fault(guest, bytes, access, site);
            self.module.branch(merge);
            self.module.label_id(merge);
        }
        physical
    }
}
