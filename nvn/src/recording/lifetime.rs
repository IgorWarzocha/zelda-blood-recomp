//! Returning a control byte invalidates handle discovery, not retained submissions.
use super::table::{COPY_PAGE_SHIFT, Recordings};
impl Recordings {
    pub(crate) fn release_control(&self, lo: u64, hi: u64) {
        if hi <= lo {
            return;
        }
        let mut inner = self.lock();
        for page in (lo >> COPY_PAGE_SHIFT)..=((hi - 1) >> COPY_PAGE_SHIFT) {
            let Some(mut ids) = inner.pages.remove(&page) else {
                continue;
            };
            ids.retain(|id| {
                if inner.slots[id]
                    .control
                    .is_some_and(|addr| (lo..hi).contains(&addr))
                {
                    inner.slots.remove(id);
                    false
                } else {
                    true
                }
            });
            if !ids.is_empty() {
                inner.pages.insert(page, ids);
            }
        }
    }
}
