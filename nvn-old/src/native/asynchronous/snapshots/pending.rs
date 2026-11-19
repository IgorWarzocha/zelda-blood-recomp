//! Diagnostic identities share visibility across recording/completion facades.
use super::*;
use crate::native::DeviceSession;
use crate::native::replay::storage_fault::Pending;
use std::sync::Arc;

impl DeviceSession {
    pub(in crate::native) fn register_pending_sources<'a>(
        &self,
        entries: impl Iterator<Item = &'a Arc<Pending>>,
    ) {
        match self.shared.sync.visibility.lock() {
            Ok(mut visibility) => visibility.pending_sources.register(entries),
            Err(_) => eprintln!(
                "nvn: pending-source ledger unavailable: visibility lock poisoned; no diagnostic identities captured"
            ),
        }
    }

    pub(in crate::native) fn pending_source_error(&self, error: Error) -> Error {
        match self.shared.sync.visibility.lock() {
            Ok(visibility) => visibility.pending_sources.annotate(error),
            Err(_) => error.context("pending-source ledger unavailable: visibility lock poisoned"),
        }
    }
}
