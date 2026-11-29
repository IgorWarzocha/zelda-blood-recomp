//! The invocation owns only changed words of a zero-initialized bank. The
//! native root writer supplies the full guest-declared size and zero tail.
use std::sync::Arc;

pub(in crate::graphics::guest_shaders) enum PointerVisitError<E> {
    Authority,
    Boundary,
    Visitor(E),
}

#[derive(Clone)]
pub(in crate::graphics::guest_shaders) enum Payload {
    Dense(Arc<[u8]>),
    Sparse(nvn::SparseData),
}

impl Payload {
    pub fn same_owner(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Dense(a), Self::Dense(b)) => Arc::ptr_eq(a, b),
            (Self::Sparse(a), Self::Sparse(b)) => a.same_owner(b),
            _ => false,
        }
    }

    pub fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Dense(a), Self::Dense(b)) => Arc::ptr_eq(a, b) || a == b,
            (Self::Sparse(a), Self::Sparse(b)) => a.same(b),
            _ => false,
        }
    }

    pub fn publish(
        &self,
        publication: &mut nvn::DataPublication,
        device: &nvn::Preparation,
        prefix: usize,
        fixed: Option<&Arc<[std::ops::Range<u32>]>>,
        ignored: [u32; 3],
    ) -> Result<nvn::PhysicalSlice, nvn::Error> {
        match self {
            Self::Dense(bytes) => publication.publish_bytes(device, bytes, prefix, fixed, ignored),
            Self::Sparse(patch) => {
                publication.publish_sparse(device, patch, prefix, fixed, ignored)
            }
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Dense(bytes) => bytes.len(),
            Self::Sparse(patch) => patch.len(),
        }
    }

    pub fn word(&self, byte: usize) -> Option<u32> {
        if byte.checked_add(4)? > self.len() {
            return None;
        }
        Some(match self {
            Self::Dense(bytes) => u32::from_le_bytes(bytes[byte..byte + 4].try_into().unwrap()),
            Self::Sparse(patch) => {
                let aligned = byte & !3;
                let bits = (byte & 3) * 8;
                let low = sparse_word(patch, aligned);
                if bits == 0 {
                    low
                } else {
                    low >> bits | sparse_word(patch, aligned + 4) << (32 - bits)
                }
            }
        })
    }

    /// The range is part of the new, zero-initialized root allocation.
    pub fn write_zeroed(&self, dst: &mut [u8]) {
        debug_assert_eq!(dst.len(), self.len());
        match self {
            Self::Dense(bytes) => dst.copy_from_slice(bytes),
            Self::Sparse(patch) => {
                for &(at, value) in patch.words() {
                    let at = usize::from(at);
                    dst[at..at + 4].copy_from_slice(&value.to_le_bytes());
                }
            }
        }
    }

    pub fn dense(&self) -> Arc<[u8]> {
        if let Self::Dense(bytes) = self {
            return bytes.clone();
        }
        let mut bytes = vec![0; self.len()];
        self.write_zeroed(&mut bytes);
        bytes.into()
    }

    pub fn visit_pointers<E>(
        &self,
        byte: usize,
        last_at: usize,
        stride: usize,
        total_slots: usize,
        visit: &mut impl FnMut(u64) -> Result<(), E>,
    ) -> Result<(), PointerVisitError<E>> {
        match self {
            Self::Dense(bytes) => visit_dense_pointers(bytes, byte, last_at, stride, visit),
            Self::Sparse(patch) => {
                if last_at.checked_add(8).is_none_or(|end| end > patch.len())
                    || !byte.is_multiple_of(4)
                    || stride < 8
                    || !stride.is_multiple_of(4)
                {
                    for at in (byte..=last_at).step_by(stride) {
                        let lo = self.word(at).ok_or(PointerVisitError::Authority)?;
                        let hi = self.word(at + 4).ok_or(PointerVisitError::Authority)?;
                        visit(u64::from(lo) | (u64::from(hi) << 32))
                            .map_err(PointerVisitError::Visitor)?;
                    }
                    return Ok(());
                }
                let words = patch.words();
                let end_exclusive = last_at + 8;
                let mut i = words.partition_point(|&(at, _)| usize::from(at) < byte);
                let mut visited_slots = 0usize;
                while i < words.len() {
                    let (w_at, w_val) = words[i];
                    let at = usize::from(w_at);
                    if at >= end_exclusive {
                        break;
                    }
                    let rem = (at - byte) % stride;
                    if rem == 0 {
                        let lo = w_val;
                        let hi = if i + 1 < words.len() && usize::from(words[i + 1].0) == at + 4 {
                            i += 1;
                            words[i].1
                        } else {
                            0
                        };
                        i += 1;
                        visited_slots += 1;
                        visit(u64::from(lo) | (u64::from(hi) << 32))
                            .map_err(PointerVisitError::Visitor)?;
                    } else if rem == 4 {
                        i += 1;
                        visited_slots += 1;
                        visit(u64::from(w_val) << 32).map_err(PointerVisitError::Visitor)?;
                    } else {
                        i += 1;
                    }
                }
                if visited_slots < total_slots {
                    visit(0).map_err(PointerVisitError::Visitor)?;
                }
                Ok(())
            }
        }
    }
}

pub(super) fn visit_dense_pointers<E>(
    bytes: &[u8],
    byte: usize,
    last_at: usize,
    stride: usize,
    visit: &mut impl FnMut(u64) -> Result<(), E>,
) -> Result<(), PointerVisitError<E>> {
    if last_at.checked_add(8).is_none_or(|end| end > bytes.len()) {
        for at in (byte..=last_at).step_by(stride) {
            let slice = bytes
                .get(at..at + 8)
                .ok_or(PointerVisitError::Authority)?;
            let pointer = u64::from_le_bytes(slice.try_into().unwrap());
            visit(pointer).map_err(PointerVisitError::Visitor)?;
        }
        return Ok(());
    }
    for at in (byte..=last_at).step_by(stride) {
        let pointer = u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        visit(pointer).map_err(PointerVisitError::Visitor)?;
    }
    Ok(())
}

fn sparse_word(patch: &nvn::SparseData, byte: usize) -> u32 {
    patch
        .words()
        .binary_search_by_key(&(byte as u16), |&(at, _)| at)
        .map_or(0, |index| patch.words()[index].1)
}
