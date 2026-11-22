//! Exact CPU fragments collected by the submission's input-capture loan.
//! No predicted address or selected surface is carried to ordered admission.
use super::*;
use std::collections::HashMap;

const READ_LIMIT: usize = 8192;
const VALUE_LIMIT: usize = READ_LIMIT * 2;

type Key = (usize, u64, u8);

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct Projection {
    values: HashMap<Key, (Weak<Source>, [u8; 4])>,
    reads: usize,
    completed: usize,
    bytes: usize,
}

impl Projection {
    fn key(source: &Arc<Source>, offset: u64, len: usize) -> Key {
        (Arc::as_ptr(source) as usize, offset, len as u8)
    }

    pub(super) fn read(&self, source: &Arc<Source>, offset: u64, out: &mut [u8]) -> bool {
        let Some((_, bytes)) = self.values.get(&Self::key(source, offset, out.len())) else {
            return false;
        };
        out.copy_from_slice(&bytes[..out.len()]);
        true
    }

    pub(super) fn remember(&mut self, source: &Arc<Source>, offset: u64, value: &[u8]) {
        if self.values.len() == VALUE_LIMIT {
            return;
        }
        let mut bytes = [0; 4];
        bytes[..value.len()].copy_from_slice(value);
        // The weak owner prevents pointer reuse until this projection ends,
        // but does not pin the source or its payload after an ordered write.
        if let std::collections::hash_map::Entry::Vacant(slot) =
            self.values.entry(Self::key(source, offset, value.len()))
        {
            slot.insert((Arc::downgrade(source), bytes));
            self.bytes += value.len();
        }
    }

    pub(super) fn completed_read(&mut self) {
        self.completed += 1;
    }

    pub(super) fn admit_read(&mut self) -> bool {
        if self.exhausted() {
            return false;
        }
        self.reads += 1;
        true
    }

    pub(super) fn exhausted(&self) -> bool {
        self.reads >= READ_LIMIT || self.values.len() >= VALUE_LIMIT
    }

    pub(super) fn report(&self, audit: bool) {
        if self.values.is_empty() && self.reads == 0 {
            return;
        }
        let (attempts, completed, fragments, bytes, exhausted) = (
            self.reads,
            self.completed,
            self.values.len(),
            self.bytes,
            self.exhausted(),
        );
        if audit {
            eprintln!(
                "nvn.word_projection cpu_attempts={attempts} cpu_completed={completed} fragments={fragments} bytes={bytes} exhausted={exhausted}"
            );
        }
        platform::frame_trace::event(
            "nvn_word_projection",
            format_args!(
                "cpu_attempts={attempts} cpu_completed={completed} fragments={fragments} bytes={bytes} exhausted={exhausted}"
            ),
        );
    }
}
