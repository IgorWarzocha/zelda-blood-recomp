//! Runtime array lookup retains exact immutable table and descriptor bounds.
use super::*;

impl Gen {
    pub(super) fn native_runtime_image_word(
        &mut self,
        binding: u32,
        header: lookup::Header,
        handle: u32,
        word: u32,
    ) -> u32 {
        let result = self.native.as_ref().unwrap().cb_result;
        let absent = self.uconst(u32::MAX);
        self.module.store(result, absent);
        let directory = self.native_root64(ROOT_IMAGES_WORD);
        let total = self.native_root32(2);
        let groups = self.uconst(header.groups);
        let enough = self.module.with_id(174, self.bool_ty, &[total, groups]);
        let zero = self.native_u64(0);
        let present = self.module.with_id(171, self.bool_ty, &[directory, zero]);
        let valid = self.module.with_id(167, self.bool_ty, &[enough, present]);
        let body = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(valid, body, done);
        self.module.label_id(body);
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
        let same_binding =
            self.module
                .with_id(170, self.bool_ty, &[actual_binding, expected_binding]);
        let same_total = self
            .module
            .with_id(170, self.bool_ty, &[actual_total, total]);
        let after_headers = self.module.with_id(174, self.bool_ty, &[first, groups]);
        let nonempty = self.module.with_id(176, self.bool_ty, &[first, end]);
        let within = self.module.with_id(178, self.bool_ty, &[end, total]);
        let count = self.module.with_id(130, self.uint_ty, &[end, first]);
        let count_valid = match header.count {
            lookup::Count::Exact(expected) => {
                let expected = self.uconst(expected);
                self.module.with_id(170, self.bool_ty, &[count, expected])
            }
            lookup::Count::Runtime { maximum } => {
                // Independent texture20 and sampler12 bounds cover real map
                // occupancy. Neither bound allocates or authorizes a tail.
                let maximum = self.uconst(maximum);
                let lower = self.module.with_id(172, self.bool_ty, &[count, self.one]);
                let upper = self.module.with_id(178, self.bool_ty, &[count, maximum]);
                self.module.with_id(167, self.bool_ty, &[lower, upper])
            }
        };
        let mut shape = same_binding;
        for check in [same_total, after_headers, nonempty, within, count_valid] {
            shape = self.module.with_id(167, self.bool_ty, &[shape, check]);
        }
        let search = self.module.id();
        let checked = self.module.id();
        self.module.selection_merge(checked);
        self.module.branch_cond(shape, search, checked);
        self.module.label_id(search);
        self.native_search_image_group(directory, binding, first, end, handle, word);
        if word == 2 {
            let element = self.module.load(self.uint_ty, result);
            let valid = self.module.with_id(176, self.bool_ty, &[element, count]);
            let bounded = self
                .module
                .with_id(169, self.uint_ty, &[valid, element, absent]);
            self.module.store(result, bounded);
        }
        self.module.branch(checked);
        self.module.label_id(checked);
        self.module.branch(done);
        self.module.label_id(done);
        self.module.load(self.uint_ty, result)
    }
}
