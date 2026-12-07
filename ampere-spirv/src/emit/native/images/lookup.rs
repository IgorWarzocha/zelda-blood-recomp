//! Exact typed cardinalities partition the runtime's sorted handle directory.
use super::*;

#[derive(Clone, Copy)]
pub(in crate::emit::native) struct Range {
    pub(super) binding: u32,
    pub(super) first: u32,
    pub(super) end: u32,
    pub(super) total: u32,
    pub(super) header: Option<Header>,
}

#[derive(Clone, Copy)]
pub(super) struct Header {
    pub(super) index: u32,
    pub(super) groups: u32,
    pub(super) count: Count,
    pub(super) sampler: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Count {
    Exact(u32),
    Runtime { maximum: u32 },
}

impl Range {
    pub(super) fn singleton(self) -> bool {
        self.header.is_none() && self.end - self.first == 1
    }

    pub(in crate::emit::native) fn runtime(self) -> bool {
        matches!(
            self.header,
            Some(Header {
                count: Count::Runtime { .. },
                ..
            })
        )
    }
}

pub(super) fn ranges(spec: &Specialization) -> Result<BTreeMap<u32, Range>, Error> {
    let mut counts = BTreeMap::new();
    for (binding, count) in spec
        .images
        .iter()
        .map(|image| (image.binding, image.count))
        .chain(
            spec.samplers
                .iter()
                .map(|sampler| (sampler.binding, sampler.count)),
        )
    {
        if count == 0 || counts.insert(binding, count).is_some() {
            return Err(Error::ImageBinding { binding });
        }
    }
    let mut ranges = BTreeMap::new();
    let directory = spec.runtime_image_directory();
    if directory {
        let groups = u32::try_from(counts.len()).map_err(|_| Error::ImageBinding { binding: 0 })?;
        for (index, (binding, count)) in counts.into_iter().enumerate() {
            let is_sampler = spec
                .samplers
                .iter()
                .any(|sampler| sampler.binding == binding);
            let runtime_image = spec.images.iter().any(|image| {
                image.binding == binding && image.runtime_array(spec.runtime_sampled_images)
            });
            let runtime_sampler = spec
                .samplers
                .iter()
                .any(|sampler| sampler.binding == binding && sampler.runtime_array(directory));
            let count = if runtime_image {
                Count::Runtime { maximum: 1 << 20 }
            } else if runtime_sampler {
                Count::Runtime {
                    maximum: MAX_RUNTIME_SAMPLER_COUNT,
                }
            } else {
                Count::Exact(count)
            };
            ranges.insert(
                binding,
                Range {
                    binding,
                    first: 0,
                    end: 0,
                    total: 0,
                    header: Some(Header {
                        index: index as u32,
                        groups,
                        count,
                        sampler: is_sampler,
                    }),
                },
            );
        }
        return Ok(ranges);
    }
    let mut total: u32 = 0;
    for (binding, count) in counts {
        let first = total;
        total = total
            .checked_add(count)
            .ok_or(Error::ImageBinding { binding })?;
        ranges.insert(
            binding,
            Range {
                binding,
                first,
                end: total,
                total: 0,
                header: None,
            },
        );
    }
    for range in ranges.values_mut() {
        range.total = total;
    }
    Ok(ranges)
}

impl Gen {
    /// The map has exactly one entry per declared descriptor, including nulls.
    /// Each group is sorted by handle; element order remains runtime-owned.
    /// This lookup remains speculative. Only its executed caller may fault.
    pub(super) fn native_image_element_uncached(&mut self, range: Range, handle: u32) -> u32 {
        self.native_image_map_element(range, handle, false)
    }

    pub(super) fn native_image_map_row(&mut self, range: Range, handle: u32) -> (u32, u32) {
        if let Some(header) = range.header {
            let (element, retained_policy) =
                self.native_runtime_image_lookup(range.binding, header, handle, true);
            return (element, retained_policy.unwrap());
        }
        let element = self.native_image_map_element(range, handle, true);
        let policy = self.native.as_ref().unwrap().image_policy_result;
        (element, self.module.load(self.uint_ty, policy))
    }

    pub(super) fn native_image_map_element(
        &mut self,
        range: Range,
        handle: u32,
        policy: bool,
    ) -> u32 {
        if let Some(header) = range.header {
            let (element, retained_policy) =
                self.native_runtime_image_lookup(range.binding, header, handle, policy);
            if let Some(retained_policy) = retained_policy {
                self.module.store(
                    self.native.as_ref().unwrap().image_policy_result,
                    retained_policy,
                );
            }
            return element;
        }
        let result = self.native.as_ref().unwrap().cb_result;
        let absent = self.uconst(u32::MAX);
        self.module.store(result, absent);
        if policy {
            self.module
                .store(self.native.as_ref().unwrap().image_policy_result, absent);
        }
        let (directory, valid) = self.native_image_directory(range);
        let body = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(valid, body, done);
        self.module.label_id(body);
        if range.singleton() {
            let offset = self.native_u64(u64::from(range.first) * 16);
            let address = self.native_add(directory, offset);
            let key = self.native_metadata32(address);
            let equal = spv_binary!(self.module, OpIEqual, self.bool_ty, key, handle);
            let found = self.module.id();
            let checked = self.module.id();
            self.module.selection_merge(checked);
            self.module.branch_cond(equal, found, checked);
            self.module.label_id(found);
            let element = self.native_selected_image_row(address, Some(range.binding), policy);
            self.module.store(result, element);
            self.module.branch(checked);
            self.module.label_id(checked);
        } else {
            let first = self.uconst(range.first);
            let end = self.uconst(range.end);
            self.native_search_image_group(directory, range.binding, first, end, handle, policy);
        }
        self.module.branch(done);
        self.module.label_id(done);
        self.module.load(self.uint_ty, result)
    }

    pub(super) fn native_image_directory(&mut self, range: Range) -> (u32, u32) {
        let count = self.native_root32(2);
        let expected = self.uconst(range.total);
        let shape = spv_binary!(self.module, OpIEqual, self.bool_ty, count, expected);
        let directory = self.native_root64(ROOT_IMAGES_WORD);
        let zero = self.native_u64(0);
        let present = spv_binary!(self.module, OpINotEqual, self.bool_ty, directory, zero);
        let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, shape, present);
        (directory, valid)
    }

    /// Ordinal and sampler policy belong to the same immutable, matched row.
    /// Read its binding once; the resident-header route already proved binding.
    pub(super) fn native_selected_image_row(
        &mut self,
        address: u32,
        binding: Option<u32>,
        policy: bool,
    ) -> u32 {
        let matched = binding.map(|binding| {
            let four = self.native_u64(4);
            let at = self.native_add(address, four);
            let group = self.native_metadata32(at);
            let expected = self.uconst(binding);
            spv_binary!(self.module, OpIEqual, self.bool_ty, group, expected)
        });
        let absent = self.uconst(u32::MAX);
        let eight = self.native_u64(8);
        let at = self.native_add(address, eight);
        let mut element = self.native_metadata32(at);
        if let Some(matched) = matched {
            element = self.module.select(self.uint_ty, matched, element, absent);
        }
        if policy {
            let offset = self.native_u64(u64::from(SAMPLER_POLICY_MAP_WORD) * 4);
            let at = self.native_add(address, offset);
            let mut policy = self.native_metadata32(at);
            if let Some(matched) = matched {
                policy = self.module.select(self.uint_ty, matched, policy, absent);
            }
            self.module
                .store(self.native.as_ref().unwrap().image_policy_result, policy);
        }
        element
    }

    pub(super) fn native_search_image_group(
        &mut self,
        directory: u32,
        binding: u32,
        first: u32,
        end: u32,
        handle: u32,
        policy: bool,
    ) {
        self.native_search_image_rows(directory, Some(binding), first, end, handle, policy);
    }

    pub(super) fn native_search_image_rows(
        &mut self,
        directory: u32,
        binding: Option<u32>,
        first: u32,
        end: u32,
        handle: u32,
        policy: bool,
    ) {
        let n = self.native.as_ref().unwrap();
        let (lo, hi, result, ty) = (n.lo, n.hi, n.cb_result, n.uint64);
        self.module.store(lo, first);
        self.module.store(hi, end);
        let head = self.module.id();
        let body = self.module.id();
        let next = self.module.id();
        let done = self.module.id();
        self.module.branch(head);
        self.module.label_id(head);
        let low = self.module.load(self.uint_ty, lo);
        let high = self.module.load(self.uint_ty, hi);
        let more = spv_binary!(self.module, OpULessThan, self.bool_ty, low, high);
        self.module.loop_merge(done, next);
        self.module.branch_cond(more, body, done);
        self.module.label_id(body);
        let distance = spv_binary!(self.module, OpISub, self.uint_ty, high, low);
        let half = spv_shift!(
            self.module,
            OpShiftRightLogical,
            self.uint_ty,
            distance,
            self.one
        );
        let middle = spv_binary!(self.module, OpIAdd, self.uint_ty, low, half);
        let index = self.native_widen(middle);
        let stride = self.native_u64(16);
        let offset = spv_binary!(self.module, OpIMul, ty, index, stride);
        let address = self.native_add(directory, offset);
        let key = self.native_metadata32(address);
        let equal = spv_binary!(self.module, OpIEqual, self.bool_ty, key, handle);
        let found = self.module.id();
        let search = self.module.id();
        let checked = self.module.id();
        self.module.selection_merge(checked);
        self.module.branch_cond(equal, found, search);
        self.module.label_id(found);
        let element = self.native_selected_image_row(address, binding, policy);
        self.module.store(result, element);
        self.module.store(lo, high);
        self.module.branch(checked);
        self.module.label_id(search);
        let before = spv_binary!(self.module, OpULessThan, self.bool_ty, key, handle);
        let after = spv_binary!(self.module, OpIAdd, self.uint_ty, middle, self.one);
        let new_low = self.module.select(self.uint_ty, before, after, low);
        let new_high = self.module.select(self.uint_ty, before, high, middle);
        self.module.store(lo, new_low);
        self.module.store(hi, new_high);
        self.module.branch(checked);
        self.module.label_id(checked);
        self.module.branch(next);
        self.module.label_id(next);
        self.module.branch(head);
        self.module.label_id(done);
    }
}
