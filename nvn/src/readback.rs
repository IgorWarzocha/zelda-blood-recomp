use crate::{Error, Submission, allocation::Buffer};
use std::sync::Arc;

/// Private staging and its producing submission travel together; no global device borrow to publish.
pub struct Readback {
    pub(crate) stage: Arc<Buffer>,
    pub(crate) ticket: Submission,
}
impl Readback {
    pub fn receipt(&self) -> &Submission {
        &self.ticket
    }
    pub fn finish(self) -> Result<Vec<u8>, Error> {
        if !self.ticket.wait_timeout(u64::MAX)? {
            return Err(ash::vk::Result::TIMEOUT.into());
        }
        self.stage.published_bytes()
    }
}
