//! Immutable source fragments already observed by the ordered qualifier.
use super::*;

const SLOTS: usize = 8192;

struct Entry {
    source: Weak<Source>,
    offset: u64,
    len: u8,
    bytes: [u8; 4],
}

#[derive(Default)]
pub(super) struct Memo(Box<[Option<Entry>]>);

impl Memo {
    fn slot(source: &Arc<Source>, offset: u64, len: usize) -> usize {
        let address = Arc::as_ptr(source) as usize as u64;
        let hash =
            (address.rotate_left(32) ^ offset ^ len as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        (hash >> (64 - SLOTS.trailing_zeros())) as usize
    }

    pub(super) fn read(&self, source: &Arc<Source>, offset: u64, out: &mut [u8]) -> bool {
        let Some(Some(entry)) = self.0.get(Self::slot(source, offset, out.len())) else {
            return false;
        };
        if !std::ptr::eq(entry.source.as_ptr(), Arc::as_ptr(source))
            || entry.offset != offset
            || usize::from(entry.len) != out.len()
        {
            return false;
        }
        out.copy_from_slice(&entry.bytes[..out.len()]);
        true
    }

    pub(super) fn remember(&mut self, source: &Arc<Source>, offset: u64, value: &[u8]) {
        if self.0.is_empty() {
            self.0 = std::iter::repeat_with(|| None).take(SLOTS).collect();
        }
        let mut bytes = [0; 4];
        bytes[..value.len()].copy_from_slice(value);
        self.0[Self::slot(source, offset, value.len())] = Some(Entry {
            source: Arc::downgrade(source),
            offset,
            len: value.len() as u8,
            bytes,
        });
    }
}
