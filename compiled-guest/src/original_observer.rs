//! Diagnostic observations of original public calls, never replacements.
use crate::{NativeGuest, RunError, observation_abi as abi};

pub use abi::Observe as OriginalCallObserver;

impl NativeGuest {
    /// Install one immutable set of original function entry observations.
    ///
    /// The diagnostic bridge rejects native leaf admission for these entries,
    /// publishes the complete CPU, and calls the resolved original function
    /// exactly once. The observer receives phase 1 before that call. A nonzero
    /// returned cookie requests phase 2 after its ordinary native return.
    /// Phase 2's address is the published Cpu.pc, which normal native RET does
    /// not replace with LR. No architectural PC or register value is invented.
    /// A stop, native fault or nonlocal jump can abandon the post-observation.
    ///
    /// Normal bridge archives omit this optional capability entirely.
    ///
    /// # Safety
    /// Install before publishing this library to any guest thread or fiber.
    /// Entries must be original function boundaries qualified against the
    /// complete admitted immutable guest image and all relevant dependencies.
    /// Every selected public call path must use native admission or dispatch,
    /// as enforced by the matching strict native emission/reuse source gate.
    /// The callback must remain callable until this library is dropped. It
    /// must return normally, borrow Cpu read-only, and preserve all guest state.
    /// It must not enter guest execution, change GuestCore ownership, schedule,
    /// switch fibers, publish GPU memory, or prepare/fault guest CPU pages.
    /// Declining observation must leave the original call untouched. The bridge
    /// preserves the complete FP environment around each diagnostic callback.
    pub unsafe fn observe_original_calls(
        &mut self,
        entries: &[u64],
        observer: OriginalCallObserver,
    ) -> Result<(), RunError> {
        if entries.is_empty()
            || entries.len() > 8
            || entries.windows(2).any(|pair| pair[0] >= pair[1])
            || entries.iter().any(|&pc| {
                pc & 3 != 0
                    || !self.modules().iter().any(|m| {
                        pc >= m.base && pc.checked_add(4).is_some_and(|end| end <= m.base + m.size)
                    })
            })
        {
            return Err(RunError::Load(
                "invalid original observation entries".into(),
            ));
        }
        let symbol = unsafe { libc::dlsym(self.handle, c"cg_install_observer".as_ptr()) };
        if symbol.is_null() {
            return Err(RunError::Load(
                "original call capture requires the original-call-observer bridge feature".into(),
            ));
        }
        let install: abi::Install = unsafe { std::mem::transmute(symbol) };
        let spec = abi::Observation {
            version: 1,
            reserved: 0,
            entries: entries.as_ptr(),
            count: entries.len(),
            invoke: Some(observer),
        };
        let status = unsafe { install(&spec) };
        if status == 0 {
            Ok(())
        } else {
            Err(RunError::Load(format!(
                "original observer admission failed ({status})"
            )))
        }
    }
}
