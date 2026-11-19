//! Prefixes resolved only through the operation's final native BDA map.
use crate::native::DeviceSession;
use crate::native::Error;
use std::fmt::Write as _;

#[derive(Default)]
pub(super) struct Memory {
    sources: Vec<(u64, vk::BufferReadback)>,
    pub requests: Vec<(String, vk::BufferReadback)>,
    pub metadata: String,
    pub complete: bool,
}

impl Memory {
    pub(super) fn source(&mut self, physical: u64, binding: (u64, u64, u64)) {
        self.sources.push((
            physical,
            vk::BufferReadback {
                buffer: binding.0,
                offset: binding.1,
                size: binding.2,
            },
        ));
    }

    pub(super) fn resolve(
        &mut self,
        runtime: &DeviceSession,
        spans: &[shader::native::MemorySpan],
        targets: &[(u8, u64, u64)],
        kind: &str,
    ) -> Result<(), Error> {
        self.complete = true;
        for &(slot, guest, declared) in targets {
            let limit = if declared == 0 {
                65536
            } else {
                declared.min(65536)
            };
            let mut wanted = 0;
            while guest != 0 && wanted < limit {
                let at = guest.checked_add(wanted).ok_or(Error::Argument)?;
                let Some(span) = spans.iter().find(|span| {
                    span.access & shader::native::ACCESS_READ != 0
                        && at >= span.guest
                        && at
                            .checked_sub(span.guest)
                            .is_some_and(|offset| offset < span.bytes)
                }) else {
                    break;
                };
                wanted += (limit - wanted).min(span.bytes - (at - span.guest));
            }
            let _ = writeln!(
                self.metadata,
                "physical_{kind}_prefix slot={slot} guest_base={guest:#x} declared_extent={declared} prefix_limit={limit} admitted_readable_prefix={wanted} unsized={}",
                declared == 0
            );
            let mut copied = 0;
            let mut part = 0;
            while guest != 0 && copied < wanted {
                let at = guest.checked_add(copied).ok_or(Error::Argument)?;
                let Some(span) = spans.iter().find(|span| {
                    span.access & shader::native::ACCESS_READ != 0
                        && at >= span.guest
                        && at
                            .checked_sub(span.guest)
                            .is_some_and(|offset| offset < span.bytes)
                }) else {
                    break;
                };
                let within = at - span.guest;
                let physical = span.physical.checked_add(within).ok_or(Error::Argument)?;
                let Some(&(base, source)) = self.sources.iter().find(|(base, source)| {
                    physical >= *base
                        && physical
                            .checked_sub(*base)
                            .is_some_and(|offset| offset < source.size)
                }) else {
                    break;
                };
                let size = (wanted - copied)
                    .min(span.bytes - within)
                    .min(source.size - (physical - base));
                let request = vk::BufferReadback {
                    buffer: source.buffer,
                    offset: source
                        .offset
                        .checked_add(physical - base)
                        .ok_or(Error::Argument)?,
                    size,
                };
                let label = format!("{kind}{slot}-part{part}");
                let _ = writeln!(
                    self.metadata,
                    "physical_{kind}_part label={label} logical_offset={copied} copied_bytes={size} native_span={span:#x?} physical_address={physical:#x} prepared_source={request:?}"
                );
                self.provenance(runtime, &label, at, size);
                self.requests.push((label, request));
                copied += size;
                part += 1;
                if self.requests.len() > 64 {
                    return Err(Error::FrameDump(
                        "selected SSBO prefix fragmentation exceeds 64 physical ranges".into(),
                    ));
                }
            }
            let _ = writeln!(
                self.metadata,
                "physical_{kind}_prefix slot={slot} copied_prefix={copied} STATUS={}",
                if wanted != 0 && copied == limit {
                    "PREFIX_COMPLETE"
                } else {
                    "INCOMPLETE_UNMAPPED_PREFIX"
                }
            );
            if wanted == 0 || copied != limit {
                self.complete = false;
            }
        }
        Ok(())
    }

    fn provenance(&mut self, runtime: &DeviceSession, label: &str, guest: u64, size: u64) {
        // Observe only retained metadata at this exact prepared operation.
        // A missing writer is unknown provenance, not evidence of CPU origin.
        match runtime.gpu_spans(guest, size) {
            Ok(spans) => {
                for span in spans.iter().take(4) {
                    match runtime.resource_provenance(*span) {
                        Ok(facts) => {
                            let _ = writeln!(
                                self.metadata,
                                "physical_ssbo_provenance label={label} guest_prefix={guest:#x}+{size:#x} backing={span:#x?} writer_identity={} facts={facts:#x?}",
                                if facts.writers.is_empty() {
                                    "UNKNOWN_NO_RETAINED_OVERLAPPING_WRITER"
                                } else {
                                    "RETAINED_OVERLAPPING_CANDIDATES_NOT_FINAL_STORE_PROOF"
                                }
                            );
                        }
                        Err(error) => {
                            let _ = writeln!(
                                self.metadata,
                                "physical_ssbo_provenance label={label} backing={span:#x?} UNKNOWN error={error:?}"
                            );
                        }
                    }
                }
                let _ = writeln!(
                    self.metadata,
                    "physical_ssbo_provenance label={label} omitted_backings={} history=existing_bounded_metadata no_payload_reads=true",
                    spans.len().saturating_sub(4)
                );
            }
            Err(error) => {
                let _ = writeln!(
                    self.metadata,
                    "physical_ssbo_provenance label={label} guest_prefix={guest:#x}+{size:#x} UNKNOWN backing_error={error:?}"
                );
            }
        }
    }
}
