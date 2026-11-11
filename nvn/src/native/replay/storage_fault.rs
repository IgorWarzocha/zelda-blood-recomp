//! Optional reflected roots are tested by the GPU, not declared executed by
//! preflight. A command with unavailable alternatives checks its real miss latch
//! before any outputs or completion callbacks can be published.
use super::{Error, Executor};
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

pub(super) struct Check {
    buffer: u64,
    stage: Stage,
    key: CacheKey,
    native_table: bool,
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
    pub(super) fn check_storage_faults(&mut self, checks: &[Check]) -> Result<(), Error> {
        if !checks.is_empty() {
            static REPORTED: std::sync::Once = std::sync::Once::new();
            REPORTED.call_once(|| {
                eprintln!("nvn: optional unmapped storage alternatives and native bindless tables use a GPU fault check at command acceptance; this bounded path waits for physical completion, while fully mapped commands remain queued");
            });
        }
        for check in checks {
            if check.native_table {
                use std::sync::atomic::{AtomicU64, Ordering};
                static CHECKS: AtomicU64 = AtomicU64::new(0);
                let n = CHECKS.fetch_add(1, Ordering::Relaxed) + 1;
                if n.is_power_of_two() {
                    eprintln!(
                        "nvn: native bindless command-acceptance physical_fault_checks={n}; source snapshots are separately cached; no placeholder descriptor miss is accepted"
                    );
                }
            }
            // Only commands containing nonzero unavailable alternatives take
            // this consumer boundary. Do not wait after every ordinary load,
            // store, descriptor or all-mapped draw/dispatch.
            // Actual buffer dirtiness must already own its recording token,
            // so this flush cannot lose writer ownership. That is not a guest
            // result publication; the caller accepts nothing after a fault.
            let bytes = self
                .gpu
                .download_range(check.buffer, 0, FAULT_BYTES)
                .map_err(Error::Renderer)?;
            let words: Vec<_> = bytes
                .chunks_exact(4)
                .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                .collect();
            if words[2] != 0 && words[6] == 0x10000 {
                return Err(Error::Unsupported(format!(
                    "executed native bindless lookup has no compatible registered descriptor: stage={:?} key={:?} misses={} handle={:#x} source_word={} guest_site=+{:#x} map_binding={}; command outputs/completion not published",
                    check.stage, check.key, words[1], words[3], words[4], words[5], words[7]
                )));
            }
            if words[2] != 0 {
                let address = u64::from(words[3]) | u64::from(words[4]) << 32;
                return Err(Error::Unsupported(format!(
                    "executed guarded GPU storage access has no available candidate: stage={:?} key={:?} misses={} first_address={address:#x} guest_site=+{:#x} instruction={} storage_kind={}; command outputs/completion not published",
                    check.stage, check.key, words[1], words[5], words[6], words[7]
                )));
            }
        }
        Ok(())
    }
}
