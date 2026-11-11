use super::super::{Range, descriptors::nvn_stage};
use super::super::{storage::Candidate, storage_fault};
use super::{Context, Error, Executor, Formatter, Issues, Runtime};

impl Executor {
    pub(super) fn preflight_buffers(
        &mut self,
        runtime: &Runtime,
        shader: &shader::TranslatedShader,
        control: &[u8],
        code: &[u8],
        issues: &mut Issues,
    ) {
        let stage = nvn_stage(shader.stage);
        for resource in &shader.uniform_buffers {
            for element in 0..resource.count.max(1) {
                let slot = i32::from(resource.slot) + i32::from(element);
                let context = Context(|f: &mut Formatter<'_>| {
                    write!(
                        f,
                        "stage={:?} key={:?} uniform set={} binding={} slot={slot} element={element}",
                        shader.stage, shader.cache_key, resource.set, resource.binding
                    )
                });
                let result = (|| {
                    match slot {
                        0 => {
                            if let Some(layout) = shader.c0 {
                                self.c0(layout, stage)?;
                            } else {
                                self.driver_bank(stage)?;
                            }
                        }
                        1 => {
                            let bytes = control.get(0x700..0x704).ok_or(Error::Argument)?;
                            let offset = u32::from_le_bytes(bytes.try_into().unwrap()) as usize;
                            code.get(offset..).ok_or(Error::Argument)?;
                        }
                        17 if stage != 2 => {}
                        3..=20 => {
                            let uniform = self.ubos[stage][(slot - 3) as usize];
                            if uniform.address == 0 || uniform.size == 0 || uniform.size > 65536 {
                                return Err(Error::Unsupported(format!(
                                    "uniform address={:#x} size={:#x}",
                                    uniform.address, uniform.size
                                )));
                            }
                            // Uniform data is either an immutable captured CPU
                            // input or a queue-ordered resident buffer slice.
                            // Preflight validates mapping, not canonical bytes.
                            runtime.counter_address_dependency(uniform.address, uniform.size)?;
                            runtime.gpu_spans(uniform.address, uniform.size)?;
                        }
                        _ => return Err(Error::Unsupported(format!("uniform bank {slot}"))),
                    }
                    Ok(())
                })();
                issues.check(&context, result);
            }
        }
        for resource in &shader.storage_buffers {
            if storage_fault::is_buffer(resource) || resource.native_table == 2 {
                continue;
            }
            let context = Context(|f: &mut Formatter<'_>| {
                write!(
                    f,
                    "stage={:?} key={:?} storage set={} binding={} slot={} count={} cbuf={} handle_word={:#x} flags={:#x}",
                    shader.stage,
                    shader.cache_key,
                    resource.set,
                    resource.binding,
                    resource.slot,
                    resource.count.max(1),
                    resource.cbuf_slot,
                    resource.handle,
                    resource.flags
                )
            });
            let guarded = resource.flags & shader::SSBO_GUARDED != 0;
            if guarded && !(0..48).contains(&resource.slot) {
                issues.push(format!(
                    "{context}: guarded storage support slot outside 0..48"
                ));
            }
            if !resource.native_word_code.is_empty() {
                issues.push(format!("{context}: dynamic bindless storage table"));
                continue;
            }
            let range = if guarded {
                self.guarded_storage(runtime, resource, shader, control, code, stage)
            } else {
                self.storage(runtime, resource, stage)
                    .map(Candidate::Available)
            };
            if let Some(candidate) = issues.check(&context, range) {
                let Candidate::Available(range) = candidate else {
                    if !shader.storage_buffers.iter().any(storage_fault::is_buffer) {
                        issues.push(format!(
                            "{context}: unavailable candidate without GPU fault detection"
                        ));
                    }
                    continue;
                };
                if guarded && range.address == 0 {
                    continue;
                } // Genuine guarded-unbound ABI.
                issues.check(&context, self.preflight_range(runtime, range));
            }
        }
    }

    fn preflight_range(&self, runtime: &Runtime, mut range: Range) -> Result<(), Error> {
        if range.address == 0 {
            return Err(Error::Unsupported("unbound buffer descriptor".into()));
        }
        let lead = range.address % u64::from(self.storage_alignment).max(1);
        range.address -= lead;
        if range.size == 0 {
            runtime.counter_span_dependency(&[runtime.gpu_contiguous(range.address)?])?;
        } else {
            range.size = range.size.checked_add(lead).ok_or(Error::Argument)?;
            runtime.counter_address_dependency(range.address, range.size)?;
            if runtime.gpu_spans(range.address, range.size)?.len() != 1 {
                return Err(Error::Unsupported("buffer descriptor crosses noncontiguous physical mappings; sparse buffers required".into()));
            }
        }
        Ok(())
    }
}
