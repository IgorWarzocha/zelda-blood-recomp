//! Exact byte unions for guest footprints and physical synchronization.
pub(crate) mod access {
    //! Original physical buffer consumers retain their exact spans and scopes.
    use crate::allocation::Span;
    use ash::vk;
    use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

    #[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
    pub(crate) struct Scope {
        pub(crate) stages: P,
        pub(crate) access: A,
        pub(crate) write: bool,
    }

    impl Scope {
        pub(crate) fn new(stages: P, access: A, write: bool) -> Self {
            Self {
                stages,
                access,
                write,
            }
        }

        pub(crate) fn join(&mut self, other: Self) {
            self.stages |= other.stages;
            self.access |= other.access;
            self.write |= other.write;
        }
    }

    #[derive(Clone)]
    pub(crate) struct Use {
        pub(crate) span: Span,
        pub(crate) scope: Scope,
    }

    #[derive(Clone, Copy)]
    pub(crate) struct UseRef<'a> {
        pub(crate) span: &'a Span,
        pub(crate) scope: Scope,
    }
    impl Use {
        pub(crate) fn borrow(&self) -> UseRef<'_> {
            UseRef {
                span: &self.span,
                scope: self.scope,
            }
        }
    }

    pub(crate) fn barrier(
        handle: vk::Buffer,
        a: u64,
        b: u64,
        src: Scope,
        dst: Scope,
    ) -> vk::BufferMemoryBarrier2<'static> {
        vk::BufferMemoryBarrier2::default()
            .buffer(handle)
            .offset(a)
            .size(b - a)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .src_stage_mask(src.stages)
            .src_access_mask(src.access)
            .dst_stage_mask(dst.stages)
            .dst_access_mask(dst.access)
    }
}
mod buffers;
mod scope {
    //! Original admitted buffer consumers lend the entry dependency's scalar scope.
    //! Exact spans remain with the operation for aliases and in-stream hazards.
    use super::Scope;
    use crate::{GpuCaps, allocation::Span};
    use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};

    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    pub(crate) struct BufferScope {
        pub scope: Scope,
        pub conditional_write: bool,
    }

    impl BufferScope {
        pub fn add(&mut self, span: &Span, scope: Scope) {
            if span.len != 0 && !scope.stages.is_empty() {
                self.scope.join(scope);
                self.conditional_write |= scope.write && span.buffer.conditional;
            }
        }

        pub fn from_scope(scope: Scope) -> Self {
            Self {
                scope,
                conditional_write: false,
            }
        }

        pub fn join(&mut self, other: Self) {
            self.scope.join(other.scope);
            self.conditional_write |= other.conditional_write;
        }

        pub fn covers(self, current: Self) -> bool {
            (current.scope.stages & !self.scope.stages).is_empty()
                && (current.scope.access & !self.scope.access).is_empty()
                && (!current.scope.write || self.scope.write)
                && (!current.conditional_write || self.conditional_write)
        }

        pub fn readonly_all(caps: &GpuCaps) -> Self {
            Self::from_scope(Scope::new(
                crate::texture::shader_stages(caps)
                    | P::VERTEX_ATTRIBUTE_INPUT
                    | P::INDEX_INPUT
                    | P::DRAW_INDIRECT
                    | P::CONDITIONAL_RENDERING_EXT,
                A::SHADER_READ
                    | A::UNIFORM_READ
                    | A::VERTEX_ATTRIBUTE_READ
                    | A::INDEX_READ
                    | A::INDIRECT_COMMAND_READ
                    | A::CONDITIONAL_RENDERING_READ_EXT,
                false,
            ))
        }

        pub fn entry(self, caps: &GpuCaps) -> Option<vk::MemoryBarrier2<'static>> {
            if self.scope.stages.is_empty() {
                return None;
            }
            let mut stages =
                P::VERTEX_SHADER | P::FRAGMENT_SHADER | P::COMPUTE_SHADER | P::ALL_TRANSFER;
            if caps.core.geometry_shader != 0 {
                stages |= P::GEOMETRY_SHADER;
            }
            if caps.core.tessellation_shader != 0 {
                stages |= P::TESSELLATION_CONTROL_SHADER | P::TESSELLATION_EVALUATION_SHADER;
            }
            if caps.mesh_shader {
                stages |= P::MESH_SHADER_EXT;
            }
            if caps.task_shader {
                stages |= P::TASK_SHADER_EXT;
            }
            // Only buffer-writing accesses need availability here (never CB/DB
            // attachment caches, and Vulkan WAR never uses read flags in srcAccess).
            let access = A::SHADER_WRITE | A::TRANSFER_WRITE;
            if self.scope.write {
                stages |= P::VERTEX_ATTRIBUTE_INPUT | P::INDEX_INPUT | P::DRAW_INDIRECT;
            }
            if self.conditional_write {
                stages |= P::CONDITIONAL_RENDERING_EXT;
            }
            Some(
                vk::MemoryBarrier2::default()
                    .src_stage_mask(stages)
                    .src_access_mask(access)
                    .dst_stage_mask(self.scope.stages)
                    .dst_access_mask(self.scope.access),
            )
        }
    }
}
pub(crate) use access::{Scope, Use, UseRef};
pub(crate) use buffers::{BufferBarriers, Hazards};
pub(crate) use scope::BufferScope;

#[derive(Default)]
pub(crate) struct Ranges(smallvec::SmallVec<[(u64, u64); 8]>);

impl Ranges {
    #[inline]
    pub(crate) fn gaps(&self, mut a: u64, b: u64, mut missing: impl FnMut(u64, u64)) {
        if a >= b {
            return;
        }
        if self.0.is_empty() {
            missing(a, b);
            return;
        }
        let mut idx = self.0.partition_point(|&(_, end)| end <= a);
        while idx < self.0.len() {
            let (l, r) = self.0[idx];
            if l >= b {
                break;
            }
            if a < l {
                missing(a, l);
            }
            if r >= b {
                return;
            }
            a = r;
            idx += 1;
        }
        if a < b {
            missing(a, b);
        }
    }

    /// Linear O(N + M) gap emission for already-sorted, non-overlapping `(start, end)` ranges.
    #[inline]
    pub(crate) fn gaps_sorted(&self, sorted: &[(u64, u64)], mut missing: impl FnMut(u64, u64)) {
        let ov = self.0.as_slice();
        if ov.is_empty() {
            for &(a, b) in sorted {
                if a < b {
                    missing(a, b);
                }
            }
            return;
        }
        let mut idx = 0usize;
        for &(mut a, b) in sorted {
            if a >= b {
                continue;
            }
            while idx < ov.len() && ov[idx].1 <= a {
                idx += 1;
            }
            let mut cur = idx;
            while cur < ov.len() {
                let (l, r) = ov[cur];
                if l >= b {
                    break;
                }
                if a < l {
                    missing(a, l);
                }
                if r >= b {
                    a = b;
                    break;
                }
                a = r;
                cur += 1;
            }
            if a < b {
                missing(a, b);
            }
        }
    }

    #[inline]
    pub(crate) fn overlaps(&self, a: u64, b: u64) -> bool {
        if a >= b || self.0.is_empty() {
            return false;
        }
        let idx = self.0.partition_point(|&(_, end)| end <= a);
        self.0.get(idx).is_some_and(|&(start, _)| start < b)
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[inline]
    pub(crate) fn covers(&self, a: u64, b: u64) -> bool {
        if a >= b {
            return true;
        }
        let idx = self.0.partition_point(|&(_, end)| end <= a);
        self.0
            .get(idx)
            .is_some_and(|&(start, end)| start <= a && end >= b)
    }

    pub(crate) fn ranges(&self) -> impl Iterator<Item = std::ops::Range<u64>> + '_ {
        self.0.iter().map(|&(start, end)| start..end)
    }

    pub(crate) fn bounds(&self) -> Option<std::ops::Range<u64>> {
        let &(start, _) = self.0.first()?;
        let &(_, end) = self.0.last()?;
        Some(start..end)
    }

    #[inline]
    pub(crate) fn intersections(&self, a: u64, b: u64, mut visit: impl FnMut(u64, u64)) {
        if a >= b || self.0.is_empty() {
            return;
        }
        let mut idx = self.0.partition_point(|&(_, end)| end <= a);
        while idx < self.0.len() {
            let (start, end) = self.0[idx];
            if start >= b {
                break;
            }
            visit(start.max(a), end.min(b));
            idx += 1;
        }
    }

    pub(crate) fn remove(&mut self, a: u64, b: u64) {
        if a >= b || self.0.is_empty() {
            return;
        }
        let first = self.0.partition_point(|&(_, end)| end <= a);
        if first >= self.0.len() || self.0[first].0 >= b {
            return;
        }
        let (s0, e0) = self.0[first];
        if s0 < a && e0 > b {
            self.0[first] = (s0, a);
            self.0.insert(first + 1, (b, e0));
            return;
        }
        let mut erase_start = first;
        if s0 < a {
            self.0[first].1 = a;
            erase_start += 1;
        }
        let mut erase_end = erase_start;
        while erase_end < self.0.len() && self.0[erase_end].1 <= b {
            erase_end += 1;
        }
        if erase_end < self.0.len() && self.0[erase_end].0 < b {
            self.0[erase_end].0 = b;
        }
        if erase_start < erase_end {
            self.0.drain(erase_start..erase_end);
        }
    }

    #[inline]
    pub fn insert(&mut self, mut a: u64, mut b: u64) {
        if a >= b {
            return;
        }
        if let Some(last) = self.0.last_mut() {
            if a > last.1 {
                self.0.push((a, b));
                return;
            }
            if a >= last.0 {
                if b > last.1 {
                    last.1 = b;
                }
                return;
            }
        }
        let idx = self.0.partition_point(|&(_, end)| end < a);
        if idx < self.0.len() && self.0[idx].0 <= b {
            if self.0[idx].0 <= a && self.0[idx].1 >= b {
                return;
            }
            a = a.min(self.0[idx].0);
            b = b.max(self.0[idx].1);
            let mut end = idx + 1;
            while end < self.0.len() && self.0[end].0 <= b {
                b = b.max(self.0[end].1);
                end += 1;
            }
            self.0[idx] = (a, b);
            if end > idx + 1 {
                self.0.drain(idx + 1..end);
            }
        } else {
            self.0.insert(idx, (a, b));
        }
    }

    pub fn into_iter(self) -> impl Iterator<Item = (u64, u64)> {
        self.0.into_iter()
    }
}
