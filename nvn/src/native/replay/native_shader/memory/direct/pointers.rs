//! Read fresh local values through the original queued operand catalogue.
use super::*;
use crate::native::asynchronous::{NativeRootFallback, NativeRootSelection};

pub(super) struct Pointers<'a> {
    keys: &'a [(u8, u32)],
    values: Vec<u64>,
}

impl<'a> Pointers<'a> {
    pub(super) fn from_keys(keys: &'a [(u8, u32)]) -> Self {
        Self {
            keys,
            values: vec![0; keys.len()],
        }
    }

    pub(super) fn collect(
        roots: Option<&'a NativeRootSelection>,
        unresolved: u32,
    ) -> Result<Self, Fallback> {
        let keys = match roots {
            Some(roots) => roots
                .direct_operands(unresolved)
                .map_err(|reason| match reason {
                    NativeRootFallback::Deferred => Fallback::Deferred,
                    NativeRootFallback::Diagnostic => Fallback::Diagnostic,
                    NativeRootFallback::Nested => Fallback::Nested,
                    NativeRootFallback::QueuedBank => Fallback::QueuedBank,
                    NativeRootFallback::ScalarBounds => Fallback::ScalarBounds,
                })?,
            None => &[],
        };
        Ok(Self::from_keys(keys))
    }

    pub(super) fn resolve(
        &mut self,
        executor: &Executor,
        source: &n::Source,
        info: n::ProgramInfo,
        banks: &mut Banks,
        groups: Option<[u32; 3]>,
    ) -> Result<(), Fallback> {
        for (&(bank, byte), value) in self.keys.iter().zip(&mut self.values) {
            // These are CPU-owned stage bytes, never queued guest memory.
            // An unavailable/error operand returns to the original ordered
            // path, preserving its discovery, failure and read ordering.
            let Some(pointer) = local::pointer(executor, source, info, banks, groups, bank, byte)
                .ok()
                .flatten()
            else {
                return Err(Fallback::Unavailable);
            };
            *value = pointer;
        }
        Ok(())
    }

    pub(super) fn get(&self, origin: &n::GlobalRoot) -> u64 {
        let key = (origin.bank, origin.byte);
        let at = self.keys.binary_search(&key).unwrap();
        self.values[at]
    }

    pub(super) fn values(&self) -> &[u64] {
        &self.values
    }
}
