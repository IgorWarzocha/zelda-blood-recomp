//! A call links sealed pages at this exact cursor. Releasing a handle changes
//! discovery, never code or leases already linked into a caller.
use super::blocks::Block;
use crate::{
    record::{Body, Error},
    texture_lifetime::{Leases, Owners},
};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct Encoder {
    pages: Vec<Arc<Block>>,
    tail: Vec<Body>,
    leases: Leases,
}

impl std::fmt::Debug for Encoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Encoder")
            .field("pages", &self.pages.len())
            .field("tail", &self.tail.len())
            .finish()
    }
}

impl Encoder {
    pub(crate) fn emit(&mut self, owners: &Owners, record: Body) {
        self.leases
            .extend_records(owners, std::slice::from_ref(&record));
        self.tail.push(record);
    }

    fn seal(&mut self) -> Result<(), Error> {
        if !self.tail.is_empty() {
            let page = Block::new(
                std::mem::take(&mut self.tail),
                std::mem::take(&mut self.leases),
            )?;
            self.pages.push(Arc::new(page));
        }
        Ok(())
    }

    pub(crate) fn link(&mut self, pages: &[Arc<Block>]) -> Result<(), Error> {
        if !pages.is_empty() {
            self.seal()?;
            self.pages.extend_from_slice(pages);
        }
        Ok(())
    }

    pub(crate) fn finish(mut self) -> Result<Arc<[Arc<Block>]>, Error> {
        self.seal()?;
        Ok(self.pages.into())
    }
}
