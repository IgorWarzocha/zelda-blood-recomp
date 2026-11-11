//! Optional reflected roots are tested by the GPU, not declared executed by
//! preflight. A command with unavailable alternatives checks its real miss latch
//! before any outputs or completion callbacks can be published.
use super::{Error, Executor, Runtime};
use shader::{CacheKey, Resource, Stage, TranslatedShader};

pub(super) const ADDRESS_BYTES: usize = 8 * 48 * 16;
pub(super) const SUPPORT_BYTES: usize = ADDRESS_BYTES + 8 * 16;
const FAULT_BYTES: u64 = 32;

pub(super) fn is_buffer(resource: &Resource) -> bool {
    resource.flags == (shader::SSBO_FAULT_BUFFER | shader::SSBO_WRITTEN)
        && resource.slot == -2
        && resource.cbuf_slot == -1
        && resource.handle == 0
        && resource.count == 1
        && resource.pointer_offsets.is_empty()
}

#[derive(Clone)]
pub(super) struct Check {
    buffer: u64,
    stage: Stage,
    key: CacheKey,
    native_table: bool,
}

pub(in crate::native) struct Readback<T> {
    ticket: T,
    checks: Vec<Check>,
}
pub(in crate::native) type Recorded = Readback<vk::RecordedBufferReadback>;
pub(in crate::native) type Submitted = Readback<vk::BufferReadbackTicket>;

impl Recorded {
    pub(super) fn retained_bytes(&self) -> u64 {
        self.checks.len() as u64 * FAULT_BYTES
    }
    pub(super) fn bind(self, batch: vk::SubmittedBatch) -> Result<Submitted, Error> {
        Ok(Readback {
            ticket: batch
                .bind_buffer_readback(self.ticket)
                .map_err(Error::Renderer)?,
            checks: self.checks,
        })
    }
}

impl Submitted {
    pub(in crate::native) fn count(&self) -> u64 {
        self.checks.len() as u64
    }
    pub(in crate::native) fn retained_bytes(&self) -> u64 {
        self.ticket.retained_bytes()
    }
    pub(in crate::native) fn validate(&self, completed: &vk::Completed) -> Result<(), Error> {
        self.ticket
            .with_ranges(completed, |ranges| {
                if ranges.len() != self.checks.len() {
                    return Err(Error::Argument);
                }
                for (check, bytes) in self.checks.iter().zip(ranges) {
                    check.validate(bytes)?;
                }
                Ok(())
            })
            .map_err(Error::Renderer)?
    }
}

pub(super) fn buffer(required: bool) -> Vec<u8> {
    let mut bytes = vec![0; if required { FAULT_BYTES as usize } else { 16 }];
    bytes[0] = u8::from(required);
    bytes
}

pub(super) fn check(buffer: u64, shader: &TranslatedShader) -> Check {
    Check {
        buffer,
        stage: shader.stage,
        key: shader.cache_key,
        native_table: shader.textures.iter().any(|r| r.native_table == 1),
    }
}

impl Executor {
    pub(super) fn record_storage_fault_checks(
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
            let requests: Vec<_> = checks
                .iter()
                .map(|check| vk::BufferReadback {
                    buffer: check.buffer,
                    offset: 0,
                    size: FAULT_BYTES,
                })
                .collect();
            let ticket = self
                .gpu
                .record_buffer_readbacks(&requests)
                .map_err(Error::Renderer)?;
            runtime.record_fault_checks(checks.len() as u64)?;
            self.recorded_storage_faults.push(Readback {
                ticket,
                checks: checks.to_vec(),
            });
        } else {
            // Explicit non-recording consumers keep their synchronous contract.
            runtime.wait_previous_fault_checks()?;
            for check in checks {
                let bytes = self
                    .gpu
                    .download_range(check.buffer, 0, FAULT_BYTES)
                    .map_err(Error::Renderer)?;
                check.validate(&bytes)?;
            }
        }
        Ok(())
    }

    pub(super) fn validate_storage_faults(
        &mut self,
        runtime: &Runtime,
        completed: &vk::Completed,
    ) -> Result<(), Error> {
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

impl Check {
    fn validate(&self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() != FAULT_BYTES as usize {
            return Err(Error::Argument);
        }
        let words: [u32; 8] = std::array::from_fn(|word| {
            u32::from_le_bytes(bytes[word * 4..word * 4 + 4].try_into().unwrap())
        });
        if words[2] != 0 && words[6] == 0x10000 {
            return Err(Error::Unsupported(format!(
                "executed native bindless lookup has no compatible registered descriptor: stage={:?} key={:?} misses={} handle={:#x} source_word={} guest_site=+{:#x} map_binding={}; command outputs/completion not published",
                self.stage, self.key, words[1], words[3], words[4], words[5], words[7]
            )));
        }
        if words[2] != 0 {
            let address = u64::from(words[3]) | u64::from(words[4]) << 32;
            return Err(Error::Unsupported(format!(
                "executed guarded GPU storage access has no available candidate: stage={:?} key={:?} misses={} first_address={address:#x} guest_site=+{:#x} instruction={} storage_kind={}; command outputs/completion not published",
                self.stage, self.key, words[1], words[5], words[6], words[7]
            )));
        }
        Ok(())
    }
}
