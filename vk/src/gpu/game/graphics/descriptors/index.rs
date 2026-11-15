//! Prove canonical element order once, retaining indexed lookup for other callers.
use super::DescriptorBinding;
use ash::vk;
use std::collections::HashMap;

pub(super) enum Elements<'a, T> {
    Ordered(std::slice::Iter<'a, T>),
    Indexed(HashMap<(u32, u32), (&'a T, usize)>),
}

impl<'a, T> Elements<'a, T> {
    pub(super) fn new(
        declared: &[DescriptorBinding],
        supplied: &'a [T],
        buffers: bool,
        key: fn(&T) -> (u32, u32),
    ) -> Self {
        if ordered(declared, supplied, buffers, key) {
            return Self::Ordered(supplied.iter());
        }
        let mut entries = HashMap::with_capacity(supplied.len());
        for supplied in supplied {
            let entry = entries.entry(key(supplied)).or_insert((supplied, 0));
            entry.1 += 1;
        }
        Self::Indexed(entries)
    }

    pub(super) fn ordered(&self) -> bool {
        matches!(self, Self::Ordered(_))
    }

    /// Consume exactly the declaration/category order used to construct this index.
    pub(super) fn next(&mut self, binding: u32, element: u32) -> Option<(&'a T, usize)> {
        match self {
            Self::Ordered(remaining) => remaining.next().map(|bound| (bound, 1)),
            Self::Indexed(entries) => entries.get(&(binding, element)).copied(),
        }
    }
}

pub(super) fn is_buffer(kind: vk::DescriptorType) -> bool {
    matches!(
        kind,
        vk::DescriptorType::UNIFORM_BUFFER | vk::DescriptorType::STORAGE_BUFFER
    )
}

fn ordered<T>(
    declared: &[DescriptorBinding],
    mut supplied: &[T],
    buffers: bool,
    key: fn(&T) -> (u32, u32),
) -> bool {
    for (index, declaration) in declared.iter().enumerate() {
        if is_buffer(declaration.kind) != buffers {
            continue;
        }
        // Duplicate declarations cannot disguise repeated supplied elements.
        // Declaration counts are small; no per-element table is needed here.
        if declared[..index]
            .iter()
            .any(|other| other.binding == declaration.binding && is_buffer(other.kind) == buffers)
        {
            return false;
        }
        for element in 0..declaration.count {
            let Some((bound, remaining)) = supplied.split_first() else {
                return false;
            };
            if key(bound) != (declaration.binding, element) {
                return false;
            }
            supplied = remaining;
        }
    }
    supplied.is_empty()
}
