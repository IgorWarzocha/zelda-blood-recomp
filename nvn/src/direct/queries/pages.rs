//! The recorder is the sole allocator. A page is reset only when no
//! recording, in-flight submission or unresolved counter references it.
use crate::{Error, allocation::Buffer, context::Context};
use ash::vk;
use std::sync::Arc;

const SLOTS: u32 = 4096;
const MAX_IDLE: usize = 4;

pub(crate) struct Page {
    pub(super) pool: vk::QueryPool,
    pub(super) raw: Arc<Buffer>,
}

impl Page {
    fn new(ctx: &Arc<Context>, kind: vk::QueryType) -> Result<Arc<Self>, Error> {
        let raw = Buffer::new(ctx, u64::from(SLOTS) * 8, false)?;
        let pool = unsafe {
            ctx.vk.create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(kind)
                    .query_count(SLOTS),
                None,
            )
        }?;
        Ok(Arc::new(Self { pool, raw }))
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        unsafe { self.raw.ctx.vk.destroy_query_pool(self.pool, None) };
    }
}

pub(super) struct Pool {
    kind: vk::QueryType,
    pages: Vec<Arc<Page>>,
    next: u32,
}

impl Pool {
    fn new(kind: vk::QueryType) -> Self {
        Self {
            kind,
            pages: Vec::new(),
            next: SLOTS,
        }
    }

    pub(super) fn full(&self) -> bool {
        self.next == SLOTS
    }

    // On devices without host reset the recorder ends rendering first.
    pub(super) fn rotate(
        &mut self,
        ctx: &Arc<Context>,
        cmd: vk::CommandBuffer,
    ) -> Result<(), Error> {
        debug_assert!(self.full());
        let page = match self
            .pages
            .iter_mut()
            .position(|p| Arc::get_mut(p).is_some())
        {
            Some(i) => self.pages.swap_remove(i),
            None => Page::new(ctx, self.kind)?,
        };
        if self.pages.len() > MAX_IDLE {
            let mut idle = 0;
            self.pages.retain_mut(|p| {
                if Arc::get_mut(p).is_some() {
                    idle += 1;
                    return idle <= MAX_IDLE;
                }
                true
            });
        }
        unsafe {
            if ctx.caps.host_query_reset {
                ctx.vk.reset_query_pool(page.pool, 0, SLOTS);
            } else {
                ctx.vk.cmd_reset_query_pool(cmd, page.pool, 0, SLOTS);
            }
        }
        self.pages.push(page);
        self.next = 0;
        Ok(())
    }

    pub(super) fn take(&mut self, pins: &mut Pins) -> (&Page, usize, u32) {
        assert!(!self.full());
        let page = self.pages.last().unwrap();
        let pin = pins.retain(page);
        let slot = self.next;
        self.next += 1;
        (page, pin, slot)
    }
}

pub(super) struct Pools {
    pub samples: Pool,
    pub ticks: Pool,
}

impl Default for Pools {
    fn default() -> Self {
        Self {
            samples: Pool::new(vk::QueryType::OCCLUSION),
            ticks: Pool::new(vk::QueryType::TIMESTAMP),
        }
    }
}

/// One reference per page per command buffer, including a report which
/// consumes an occlusion query from an earlier submission.
#[derive(Default)]
pub(crate) struct Pins(pub Vec<Arc<Page>>);

impl Pins {
    pub(super) fn retain(&mut self, page: &Arc<Page>) -> usize {
        if let Some(i) = self.0.iter().position(|p| Arc::ptr_eq(p, page)) {
            return i;
        }
        let i = self.0.len();
        self.0.push(page.clone());
        i
    }
}
