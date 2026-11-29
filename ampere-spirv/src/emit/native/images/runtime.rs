//! Runtime array lookup retains exact immutable table and descriptor bounds.
use super::*;

impl Gen {
    pub(super) fn native_runtime_image_element(
        &mut self,
        binding: u32,
        header: lookup::Header,
        handle: u32,
        policy: bool,
    ) -> u32 {
        let result = self.native.as_ref().unwrap().cb_result;
        let absent = self.uconst(u32::MAX);
        self.module.store(result, absent);
        if policy {
            self.module
                .store(self.native.as_ref().unwrap().image_policy_result, absent);
        }
        let directory = self.native_root64(ROOT_IMAGES_WORD);
        let total = self.native_root32(2);
        let groups = self.uconst(header.groups);
        let enough = spv_binary!(
            self.module,
            OpUGreaterThanEqual,
            self.bool_ty,
            total,
            groups
        );
        let zero64 = self.native_u64(0);
        let present = spv_binary!(self.module, OpINotEqual, self.bool_ty, directory, zero64);
        let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, enough, present);
        let body = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(valid, body, done);
        self.module.label_id(body);
        let tag = self.native_metadata32(directory);
        let four = self.native_u64(4);
        let at = self.native_add(directory, four);
        let marker = self.native_metadata32(at);
        let magic = self.uconst(crate::interface::ImageMapSlice::MAGIC);
        let is_magic = spv_binary!(self.module, OpIEqual, self.bool_ty, tag, magic);
        let is_zero = spv_binary!(self.module, OpIEqual, self.bool_ty, marker, self.zero);
        let segmented = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, is_magic, is_zero);
        let resident = self.module.id();
        let flat = self.module.id();
        let joined = self.module.id();
        self.module.selection_merge(joined);
        self.module.branch_cond(segmented, resident, flat);
        self.module.label_id(resident);
        self.native_runtime_image_element_resident(
            directory, total, binding, header, handle, policy,
        );
        self.module.branch(joined);
        self.module.label_id(flat);
        self.native_runtime_image_element_flat(directory, total, binding, header, handle, policy);
        self.module.branch(joined);
        self.module.label_id(joined);
        self.module.branch(done);
        self.module.label_id(done);
        self.module.load(self.uint_ty, result)
    }

    fn native_runtime_image_element_resident(
        &mut self,
        directory: u32,
        total: u32,
        binding: u32,
        header: lookup::Header,
        handle: u32,
        policy: bool,
    ) {
        let at = |this: &mut Self, address, byte| {
            let offset = this.native_u64(byte);
            let address = this.native_add(address, offset);
            this.native_metadata32(address)
        };
        let version = at(self, directory, 8);
        let actual_groups = at(self, directory, 12);
        let expected_version = self.uconst(crate::interface::ImageMapSlice::VERSION);
        let same_version = spv_binary!(
            self.module,
            OpIEqual,
            self.bool_ty,
            version,
            expected_version
        );
        let groups = self.uconst(header.groups);
        let same_groups = spv_binary!(self.module, OpIEqual, self.bool_ty, actual_groups, groups);
        let expected_total = self.uconst(header.groups + 1);
        let same_total = spv_binary!(self.module, OpIEqual, self.bool_ty, total, expected_total);
        let valid = spv_binary!(
            self.module,
            OpLogicalAnd,
            self.bool_ty,
            same_version,
            same_groups
        );
        let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, valid, same_total);
        let body = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(valid, body, done);
        self.module.label_id(body);
        let offset = self.native_u64(u64::from(header.index + 1) * 16);
        let address = self.native_add(directory, offset);
        let actual_binding = at(self, address, 0);
        let count = at(self, address, 4);
        let eight = self.native_u64(8);
        let pointer = self.native_add(address, eight);
        let rows = self.native_metadata64(pointer);
        let expected_binding = self.uconst(binding);
        let same_binding = spv_binary!(
            self.module,
            OpIEqual,
            self.bool_ty,
            actual_binding,
            expected_binding
        );
        let count_valid = match header.count {
            lookup::Count::Exact(expected) => {
                let expected = self.uconst(expected);
                spv_binary!(self.module, OpIEqual, self.bool_ty, count, expected)
            }
            lookup::Count::Runtime { maximum } => {
                let maximum = self.uconst(maximum);
                let lower = spv_binary!(self.module, OpUGreaterThan, self.bool_ty, count, self.zero);
                let upper =
                    spv_binary!(self.module, OpULessThanEqual, self.bool_ty, count, maximum);
                spv_binary!(self.module, OpLogicalAnd, self.bool_ty, lower, upper)
            }
        };
        let zero64 = self.native_u64(0);
        let present = spv_binary!(self.module, OpINotEqual, self.bool_ty, rows, zero64);
        let mask = self.native_u64(3);
        let ty = self.native.as_ref().unwrap().uint64;
        let low = spv_binary!(self.module, OpBitwiseAnd, ty, rows, mask);
        let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, low, zero64);
        let wide_count = self.native_widen(count);
        let stride = self.native_u64(16);
        let bytes = spv_binary!(self.module, OpIMul, ty, wide_count, stride);
        let end = self.native_add(rows, bytes);
        let no_wrap = spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, end, rows);
        let mut valid = same_binding;
        for check in [count_valid, present, aligned, no_wrap] {
            valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, valid, check);
        }
        let search = self.module.id();
        let checked = self.module.id();
        self.module.selection_merge(checked);
        self.module.branch_cond(valid, search, checked);
        self.module.label_id(search);
        // Exact binding identity belongs to this immutable header. Row contents
        // can therefore be shared by stages without rewriting a binding word.
        self.native_search_image_rows(rows, None, self.zero, count, handle, policy);
        {
            let result = self.native.as_ref().unwrap().cb_result;
            let element = self.module.load(self.uint_ty, result);
            let valid = spv_binary!(self.module, OpULessThan, self.bool_ty, element, count);
            let absent = self.uconst(u32::MAX);
            let bounded = self.module.select(self.uint_ty, valid, element, absent);
            self.module.store(result, bounded);
        }
        self.module.branch(checked);
        self.module.label_id(checked);
        self.module.branch(done);
        self.module.label_id(done);
    }

    fn native_runtime_image_element_flat(
        &mut self,
        directory: u32,
        total: u32,
        binding: u32,
        header: lookup::Header,
        handle: u32,
        policy: bool,
    ) {
        // The common layout selector already admitted this immutable root and
        // its complete header extent. Preserve that proof in the legacy arm.
        let result = self.native.as_ref().unwrap().cb_result;
        let absent = self.uconst(u32::MAX);
        let groups = self.uconst(header.groups);
        let offset = self.native_u64(u64::from(header.index) * 16);
        let address = self.native_add(directory, offset);
        let at = |this: &mut Self, byte| {
            let offset = this.native_u64(byte);
            let address = this.native_add(address, offset);
            this.native_metadata32(address)
        };
        let actual_binding = at(self, 0);
        let first = at(self, 4);
        let end = at(self, 8);
        let actual_total = at(self, 12);
        let expected_binding = self.uconst(binding);
        let same_binding = spv_binary!(
            self.module,
            OpIEqual,
            self.bool_ty,
            actual_binding,
            expected_binding
        );
        let same_total = spv_binary!(self.module, OpIEqual, self.bool_ty, actual_total, total);
        let after_headers = spv_binary!(
            self.module,
            OpUGreaterThanEqual,
            self.bool_ty,
            first,
            groups
        );
        let nonempty = spv_binary!(self.module, OpULessThan, self.bool_ty, first, end);
        let within = spv_binary!(self.module, OpULessThanEqual, self.bool_ty, end, total);
        let count = spv_binary!(self.module, OpISub, self.uint_ty, end, first);
        let count_valid = match header.count {
            lookup::Count::Exact(expected) => {
                let expected = self.uconst(expected);
                spv_binary!(self.module, OpIEqual, self.bool_ty, count, expected)
            }
            lookup::Count::Runtime { maximum } => {
                // Independent texture20 and sampler12 bounds cover real map
                // occupancy. Neither bound allocates or authorizes a tail.
                let maximum = self.uconst(maximum);
                let lower = spv_binary!(self.module, OpUGreaterThan, self.bool_ty, count, self.zero);
                let upper =
                    spv_binary!(self.module, OpULessThanEqual, self.bool_ty, count, maximum);
                spv_binary!(self.module, OpLogicalAnd, self.bool_ty, lower, upper)
            }
        };
        let mut shape = same_binding;
        for check in [same_total, after_headers, nonempty, within, count_valid] {
            shape = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, shape, check);
        }
        let search = self.module.id();
        let checked = self.module.id();
        self.module.selection_merge(checked);
        self.module.branch_cond(shape, search, checked);
        self.module.label_id(search);
        self.native_search_image_group(directory, binding, first, end, handle, policy);
        {
            let element = self.module.load(self.uint_ty, result);
            let valid = spv_binary!(self.module, OpULessThan, self.bool_ty, element, count);
            let bounded = self.module.select(self.uint_ty, valid, element, absent);
            self.module.store(result, bounded);
        }
        self.module.branch(checked);
        self.module.label_id(checked);
    }
}
