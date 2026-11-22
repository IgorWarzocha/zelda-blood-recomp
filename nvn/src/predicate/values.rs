//! Bounded page retention for distinct original conditional result words.
use crate::{
    Error,
    allocation::{Buffer, Span},
    context::Context,
};
use std::{collections::VecDeque, sync::Arc};

const PAGE_BYTES: u64 = 64 << 10;
const RETAINED_PAGES: usize = 16;

struct Page {
    buffer: Arc<Buffer>,
    used: u64,
}

#[derive(Default)]
pub(super) struct Arena {
    current: Option<Page>,
    retired: VecDeque<Arc<Buffer>>,
    requests: u64,
    created: u64,
    reused: u64,
}

impl Arena {
    pub(super) fn lease(&mut self, ctx: &Arc<Context>) -> Result<Span, Error> {
        if let Some(page) = &mut self.current
            && Arc::strong_count(&page.buffer) == 1
        {
            // Every comparison, gate, recording and in-flight submission owns
            // this same Buffer strongly. No weak value lease can revive a word.
            page.used = 0;
            self.reused += 1;
        }
        let replace = self.current.as_ref().is_none_or(|p| p.used == PAGE_BYTES);
        if replace {
            let available = self.retired.iter().position(|b| Arc::strong_count(b) == 1);
            let buffer = if let Some(index) = available {
                self.reused += 1;
                self.retired.remove(index).unwrap()
            } else {
                let buffer = Buffer::predicate(ctx, PAGE_BYTES)?;
                self.created += 1;
                buffer
            };
            if let Some(previous) = self.current.replace(Page { buffer, used: 0 }) {
                while self.retired.len() >= RETAINED_PAGES {
                    self.retired.pop_front();
                }
                self.retired.push_back(previous.buffer);
            }
        }
        let page = self.current.as_mut().unwrap();
        let span = Span {
            buffer: page.buffer.clone(),
            offset: page.used,
            len: 4,
        };
        page.used += 4;
        self.requests += 1;
        if replace || self.requests.is_multiple_of(1024) {
            platform::frame_trace::event(
                "nvn_predicate_values",
                format_args!(
                    "values={} pages_created={} page_reuses={} words_per_page={} cached_pages={} cached_page_bytes={}",
                    self.requests,
                    self.created,
                    self.reused,
                    PAGE_BYTES / 4,
                    self.retired.len() + 1,
                    (self.retired.len() as u64 + 1) * PAGE_BYTES,
                ),
            );
        }
        Ok(span)
    }
}
