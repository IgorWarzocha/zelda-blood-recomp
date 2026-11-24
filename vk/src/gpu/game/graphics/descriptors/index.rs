//! Prove canonical element order while admitting those elements.
//! An index is built only when the supplied order is not the declaration.
use ash::vk;
use std::collections::HashMap;

pub(super) enum Elements<'a, T> {
    Ordered {
        supplied: &'a [T],
        cursor: usize,
        key: fn(&T) -> (u32, u32),
    },
    Indexed(HashMap<(u32, u32), (&'a T, usize)>),
}

impl<'a, T> Elements<'a, T> {
    pub(super) fn ordered(supplied: &'a [T], key: fn(&T) -> (u32, u32)) -> Self {
        Self::Ordered {
            supplied,
            cursor: 0,
            key,
        }
    }

    pub(super) fn indexed(supplied: &'a [T], key: fn(&T) -> (u32, u32)) -> Self {
        let mut entries = HashMap::with_capacity(supplied.len());
        for supplied in supplied {
            let entry = entries.entry(key(supplied)).or_insert((supplied, 0));
            entry.1 += 1;
        }
        Self::Indexed(entries)
    }

    /// Every supplied element was the next declared element.
    pub(super) fn accepted(&self) -> bool {
        match self {
            Self::Ordered {
                supplied, cursor, ..
            } => *cursor == supplied.len(),
            Self::Indexed(_) => true,
        }
    }

    /// Consume exactly the declaration/category order used to construct this index.
    pub(super) fn next(
        &mut self,
        binding: u32,
        element: u32,
    ) -> Result<Option<(&'a T, usize)>, ()> {
        match self {
            Self::Ordered {
                supplied,
                cursor,
                key,
            } => {
                let bound = supplied.get(*cursor).ok_or(())?;
                if key(bound) != (binding, element) {
                    return Err(());
                }
                *cursor += 1;
                Ok(Some((bound, 1)))
            }
            Self::Indexed(entries) => Ok(entries.get(&(binding, element)).copied()),
        }
    }
}

pub(super) fn is_buffer(kind: vk::DescriptorType) -> bool {
    matches!(
        kind,
        vk::DescriptorType::UNIFORM_BUFFER | vk::DescriptorType::STORAGE_BUFFER
    )
}
