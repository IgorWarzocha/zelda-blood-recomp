//! Guest binding runs remain the value owner through logical reads and physical publication.
mod layout;
mod values;
pub use layout::Layout;
use layout::{Origin, Span};
use std::{ops::Range, sync::Arc};
pub use values::Run;

#[derive(Clone)]
pub struct Inputs {
    layout: Arc<Layout>,
    runs: Arc<[Run]>,
    launch: [u32; 6],
}

impl Inputs {
    pub fn new(layout: &Arc<Layout>, launch: [u32; 6]) -> Self {
        Self {
            layout: layout.clone(),
            runs: vec![Run::default(); layout.runs].into(),
            launch,
        }
    }

    pub fn run_matches(&self, index: usize, run: &Run) -> bool {
        self.runs[index].same(run)
    }

    pub fn buffer_ranges(&self, index: usize) -> &[(u64, u32)] {
        self.runs[index].ranges()
    }

    pub fn same_run_owner(&self, older: &Self, index: usize) -> bool {
        Arc::ptr_eq(&self.runs, &older.runs) || self.runs[index].same_owner(&older.runs[index])
    }

    pub fn set_run(&mut self, index: usize, run: Run) {
        Arc::make_mut(&mut self.runs)[index] = run;
    }

    pub fn set_launch(&mut self, launch: [u32; 6]) {
        self.launch = launch;
    }

    pub fn len(&self) -> usize {
        self.layout.len
    }

    fn origin_word(&self, span: Span, relative: usize) -> u32 {
        match span.origin {
            Origin::Run { index, stride } => {
                self.runs[index].word(relative / stride, (relative % stride) / 4)
            }
            Origin::Launch(index) => self.launch[index],
            Origin::Literal(value) => value,
        }
    }

    pub fn word(&self, byte: usize) -> Option<u32> {
        if byte.checked_add(4)? > self.len() {
            return None;
        }
        let spans = &self.layout.spans;
        let first = spans.partition_point(|span| span.end <= byte);
        let Some(span) = spans.get(first) else {
            return Some(0);
        };
        if span.start >= byte + 4 {
            return Some(0);
        }
        if span.start <= byte && byte + 4 <= span.end && (byte - span.base).is_multiple_of(4) {
            return Some(self.origin_word(*span, byte - span.base));
        }
        let mut bytes = [0; 4];
        for span in spans[first..]
            .iter()
            .take_while(|span| span.start < byte + 4)
        {
            for at in byte.max(span.start)..(byte + 4).min(span.end) {
                let offset = at - span.base;
                bytes[at - byte] = (self.origin_word(*span, offset) >> (offset % 4 * 8)) as u8;
            }
        }
        Some(u32::from_le_bytes(bytes))
    }

    pub(super) fn next_word(
        &self,
        span_index: &mut usize,
        mut at: usize,
        end: usize,
    ) -> Option<(u32, u32)> {
        let spans = &self.layout.spans;
        while at < end {
            let span = *spans.get(*span_index)?;
            if at >= span.end {
                *span_index += 1;
                continue;
            }
            at = at.max(span.start & !3);
            if at >= end {
                break;
            }
            if !self.layout.aligned {
                let word = self.word(at)?;
                if word != 0 {
                    return Some((at as u32, word));
                }
                at += 4;
                continue;
            }
            if let Origin::Run { index, stride } = span.origin {
                let slot = (at - span.base) / stride;
                let Some(next) = self.runs[index].next_slot(slot) else {
                    *span_index += 1;
                    continue;
                };
                at = at.max(span.base + next * stride);
                if at >= span.end {
                    *span_index += 1;
                    at = span.end;
                    continue;
                }
                if at >= end {
                    break;
                }
            }
            let word = self.origin_word(span, at - span.base);
            if word != 0 {
                return Some((at as u32, word));
            }
            at += 4;
        }
        None
    }

    /// Physical consumers comparing the same projection only need changed
    /// operands. An unaligned overlay may split a native word across two runs.
    pub(super) fn changed_ranges<'a>(
        &'a self,
        older: &'a Self,
    ) -> Option<impl Iterator<Item = Range<usize>> + 'a> {
        (Arc::ptr_eq(&self.layout, &older.layout) && self.layout.aligned).then(|| {
            self.layout.spans.iter().filter_map(move |span| {
                let changed = match span.origin {
                    Origin::Run { index, .. } => !self.runs[index].same_owner(&older.runs[index]),
                    Origin::Launch(index) => self.launch[index] != older.launch[index],
                    Origin::Literal(_) => false,
                };
                changed.then_some(span.start..span.end)
            })
        })
    }

    pub(super) fn first_span(&self, at: usize) -> usize {
        self.layout.spans.partition_point(|span| span.end <= at)
    }

    pub fn write_zeroed(&self, bytes: &mut [u8]) {
        assert_eq!(bytes.len(), self.len());
        let mut span = 0;
        let mut start = 0;
        while let Some((offset, word)) = self.next_word(&mut span, start, bytes.len()) {
            let offset = offset as usize;
            bytes[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
            start = offset + 4;
        }
    }
}
