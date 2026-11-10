//! Retain a complete flat submission before any CPU visibility wait.
use super::table::Recordings;
use crate::record::{Body, CommandHandle, Error};
use std::sync::atomic::Ordering;

impl Recordings {
    pub(crate) fn owned_submission(&self, handles: &[CommandHandle]) -> Result<Vec<Body>, Error> {
        let inner = self.lock();
        for handle in handles {
            if !inner.is_live(*handle) {
                return Err(Error::NotLive);
            }
        }
        fn flatten(
            inner: &super::table::Inner,
            handle: CommandHandle,
            stack: &mut Vec<u64>,
            out: &mut Vec<Body>,
        ) -> Result<(), Error> {
            if stack.len() >= 16 {
                return Err(Error::CallDepth);
            }
            if stack.contains(&handle.value()) {
                return Err(Error::Corrupt);
            }
            let slot = inner.slots.get(&handle.value()).ok_or(Error::NotLive)?;
            stack.push(handle.value());
            for body in &slot.records {
                match body {
                    Body::Call(call) => {
                        flatten(inner, CommandHandle::new(call.target.value()), stack, out)?
                    }
                    Body::Jump(_) => return Err(Error::Corrupt),
                    Body::End => {
                        stack.pop();
                        return Ok(());
                    }
                    Body::Begin => {}
                    body => out.push(body.clone()),
                }
            }
            Err(Error::Corrupt)
        }
        let mut out = Vec::new();
        for handle in handles {
            flatten(&inner, *handle, &mut Vec::new(), &mut out)?;
        }
        Ok(out)
    }
    /// Called only after CPU visibility waits and final deferred capture, in
    /// the same host runtime critical section as enqueue.
    pub(crate) fn issue_owned(&self) -> u64 {
        self.submits.fetch_add(1, Ordering::Relaxed) + 1
    }
}
