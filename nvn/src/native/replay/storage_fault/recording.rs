//! Fault ticket recording and synchronous consumer boundaries.
use super::*;

impl Executor {
    pub(in crate::native::replay) fn record_storage_fault_checks(
        &mut self,
        runtime: &Runtime,
        checks: &[Check],
    ) -> Result<(), Error> {
        if checks.is_empty() {
            return Ok(());
        }
        static REPORTED: std::sync::Once = std::sync::Once::new();
        REPORTED.call_once(|| {
            eprintln!("nvn: GPU fault latches use immutable per-command tickets; recording continues, physical verdicts gate canonical bytes/events/presentation and guest CPU admission");
        });
        for check in checks {
            if check.native_table {
                use std::sync::atomic::{AtomicU64, Ordering};
                static CHECKS: AtomicU64 = AtomicU64::new(0);
                let n = CHECKS.fetch_add(1, Ordering::Relaxed) + 1;
                if n.is_power_of_two() {
                    eprintln!(
                        "nvn: native bindless queued_fault_checks={n}; immutable latches validated at real completion/CPU consumers, no placeholder descriptor miss is accepted"
                    );
                }
            }
        }
        if runtime.replay_recording {
            let operation = self.gpu.recorded();
            let mut checks = checks.to_vec();
            for check in &mut checks {
                check.pending = Some(Arc::new(Pending::new(check, operation)));
            }
            runtime
                .register_pending_sources(checks.iter().filter_map(|check| check.pending.as_ref()));
            let evidence = association::enabled()?;
            let requests: Vec<_> = checks
                .iter()
                .flat_map(|check| {
                    std::iter::once(vk::BufferReadback {
                        buffer: check.buffer,
                        offset: check.offset,
                        size: check.fault_bytes(),
                    })
                    .chain(check.capture.iter().flat_map(|inputs| inputs.requests()))
                })
                .collect();
            let mut cookies = Vec::new();
            if evidence {
                let mut request_index = 0;
                for check in &checks {
                    if check.direct_native {
                        let expected = check
                            .native_context
                            .as_ref()
                            .and_then(|context| context.expected_cookie())
                            .ok_or(Error::Argument)?;
                        cookies.push(vk::BufferReadbackCookie {
                            request_index,
                            byte_offset: 28,
                            expected,
                        });
                    }
                    request_index += check.range_count();
                }
            }
            let evidence_required = !cookies.is_empty();
            let ticket = if evidence_required {
                self.gpu
                    .record_buffer_readbacks_with_evidence(&requests, &cookies)
            } else if checks
                .iter()
                .all(|check| check.direct_native && check.capture.is_none())
            {
                // Native preparation allocates a fresh state arena per stage
                // operation. Its fault range has no subsequent writer; keep
                // each verdict distinct while copying at the prefix boundary.
                self.gpu.record_immutable_buffer_readbacks(&requests)
            } else {
                self.gpu.record_buffer_readbacks(&requests)
            }
            .map_err(Error::Renderer)?;
            runtime.record_fault_checks(checks.len() as u64)?;
            self.recorded_storage_faults.push(Readback {
                ticket,
                checks,
                evidence_required,
                scene_receipt: None,
            });
        } else {
            // Explicit non-recording consumers keep their synchronous contract.
            runtime.wait_previous_fault_checks()?;
            for check in checks {
                let bytes = self
                    .gpu
                    .download_range(check.buffer, check.offset, check.fault_bytes())
                    .map_err(Error::Renderer)?;
                check.validate(&bytes)?;
            }
        }
        Ok(())
    }

    pub(in crate::native::replay) fn validate_storage_faults(
        &mut self,
        runtime: &Runtime,
        completed: &vk::Completed,
    ) -> Result<(), Error> {
        runtime.validate_recorded_prefix_faults(completed)?;
        runtime.wait_previous_fault_checks()?;
        let mut count = 0;
        for check in &self.storage_faults {
            check.validate(completed)?;
            count += check.count();
        }
        if count != 0 {
            runtime.complete_fault_checks(runtime.active_replay_epoch()?, count)?;
        }
        self.storage_faults.clear();
        Ok(())
    }
}
