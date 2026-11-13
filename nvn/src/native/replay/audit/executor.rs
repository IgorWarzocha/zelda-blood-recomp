//! Prefix observations of existing CPU-visible replay inputs/writebacks.
use super::{SAMPLE, hex};
use crate::native::Runtime;
use crate::native::replay::Executor;

impl Executor {
    pub(in crate::native::replay) fn audit_images(
        &mut self,
        runtime: &Runtime,
        images: &[vk::graphics::ImageBinding],
    ) {
        if !self.audit.enabled() {
            return;
        }
        for image in images {
            let Some(view_id) = image.view else {
                continue;
            };
            if !self.audit.enabled() || !self.audit.first(format!("image-view:{view_id}")) {
                continue;
            }
            for (&serial, gpu) in &self.textures {
                if let Some((key, _)) = gpu.views.iter().find(|(_, view)| view.id == view_id) {
                    if let Some(texture) = runtime.textures.get(&serial) {
                        let text_end = key.len().saturating_sub(8);
                        self.audit.line(format!("image-view view={view_id} serial={serial} gpu={} guest_storage={:#x} desc={:?} view_format_kind_level_count_layer_count_swizzle_storage={:?} aspect_usage_hex={}", gpu.id, texture.storage, texture.desc, String::from_utf8_lossy(&key[..text_end]), hex(&key[text_end..])));
                    }
                }
            }
        }
    }

    pub(in crate::native::replay) fn audit_buffer_input(
        &mut self,
        runtime: &Runtime,
        kind: &str,
        address: u64,
        size: u64,
    ) {
        if !self.audit.enabled()
            || !self.audit.first(format!(
                "input:{}:{kind}:{address}:{size}",
                self.audit.pipeline
            ))
        {
            return;
        }
        let resolved_size = if size == 0 {
            runtime
                .gpu_contiguous(address)
                .map(|span| span.size)
                .unwrap_or(0)
        } else {
            size
        };
        let sample = match runtime.gpu_read(address, resolved_size.min(SAMPLE as u64) as usize) {
            Ok(bytes) => hex(&bytes),
            Err(error) => format!("unavailable:{error:?}"),
        };
        self.audit.line(format!("buffer-input pipeline={} kind={kind} guest={address:#x} size={size:#x} resolved_size={resolved_size:#x} prefix_hex={sample}", self.audit.pipeline));
    }

    pub(in crate::native::replay) fn audit_shader(
        &mut self,
        runtime: &Runtime,
        program: u64,
        shader: &shader::TranslatedShader,
        control: &[u8],
        code: &[u8],
    ) {
        if !self.audit.enabled()
            || !self
                .audit
                .first(format!("shader:{program}:{:?}", shader.cache_key))
        {
            return;
        }
        let stage = super::super::descriptors::nvn_stage(shader.stage);
        self.audit.line(format!(
            "shader pipeline={} program={program} stage={:?} cache_key={:?} spirv_words={}",
            self.audit.pipeline,
            shader.stage,
            shader.cache_key,
            shader.spirv.len()
        ));
        for (bank, root) in self.roots[stage].iter().enumerate() {
            if !self.audit.enabled() {
                break;
            }
            if bank == 0 || root.iter().any(|&word| word != 0) {
                let bytes: Vec<_> = root.iter().flat_map(|word| word.to_le_bytes()).collect();
                self.audit.line(format!(
                    "root stage={stage} bank={bank} prefix_hex={}",
                    hex(&bytes)
                ));
            }
        }
        for resource in &shader.uniform_buffers {
            for element in 0..resource.count.max(1) {
                if !self.audit.enabled() {
                    return;
                }
                let slot = i32::from(resource.slot) + i32::from(element);
                let (address, size, bytes) = match slot {
                    0 => {
                        let bank = shader.c0.map_or_else(
                            || self.driver_bank(stage),
                            |layout| self.c0(layout, stage),
                        );
                        let size = bank.as_ref().map_or(0, |bytes| bytes.len() as u64);
                        (
                            0,
                            size,
                            bank.map(|mut bytes| {
                                bytes.truncate(SAMPLE);
                                bytes
                            }),
                        )
                    }
                    1 => {
                        let offset =
                            u32::from_le_bytes(control[0x700..0x704].try_into().unwrap()) as usize;
                        let bytes = code.get(offset..).unwrap_or_default();
                        (
                            0,
                            bytes.len() as u64,
                            Ok(bytes[..bytes.len().min(SAMPLE)].to_vec()),
                        )
                    }
                    17 if stage != 2 => (
                        0,
                        256,
                        Ok(self.roots[stage][0]
                            .iter()
                            .flat_map(|word| word.to_le_bytes())
                            .collect()),
                    ),
                    3..=20 => {
                        let range = self.ubos[stage][(slot - 3) as usize];
                        (
                            range.address,
                            range.size,
                            runtime.uniform_read(
                                range.address,
                                range.size.min(SAMPLE as u64) as usize,
                            ),
                        )
                    }
                    _ => continue,
                };
                let sample = match bytes {
                    Ok(bytes) => hex(&bytes),
                    Err(error) => format!("unavailable:{error:?}"),
                };
                self.audit.line(format!("ubo stage={stage} slot={slot} binding={} element={element} guest={address:#x} size={size:#x} prefix_hex={sample}", resource.binding));
            }
        }
        for resource in &shader.storage_buffers {
            if super::super::storage_fault::is_buffer(resource) {
                continue;
            }
            if !self.audit.enabled() {
                return;
            }
            let range = if resource.flags & shader::SSBO_GUARDED != 0 {
                self.guarded_storage(runtime, resource, shader, control, code, stage)
            } else {
                self.storage(runtime, resource, stage)
                    .map(super::super::storage::Candidate::Available)
            };
            match range {
                Ok(super::super::storage::Candidate::Unavailable { address, size }) => {
                    self.audit.line(format!("ssbo stage={stage} binding={} slot={} unavailable_alternative={address:#x}+{size:#x}; dynamic GPU access check required", resource.binding, resource.slot));
                }
                Ok(super::super::storage::Candidate::Available(range)) => {
                    let size = if range.size == 0 {
                        runtime
                            .gpu_contiguous(range.address)
                            .map(|span| span.size)
                            .unwrap_or(0)
                    } else {
                        range.size
                    };
                    let sample = runtime.gpu_read(range.address, size.min(SAMPLE as u64) as usize);
                    let sample = match sample {
                        Ok(bytes) => hex(&bytes),
                        Err(error) => format!("unavailable:{error:?}"),
                    };
                    self.audit.line(format!("ssbo stage={stage} binding={} slot={} guest={:#x} size={:#x} prefix_hex={sample}", resource.binding, resource.slot, range.address, range.size));
                }
                Err(error) => self.audit.line(format!(
                    "ssbo stage={stage} binding={} observation_unavailable={error:?}",
                    resource.binding
                )),
            }
        }
    }

    // These are CPU-visible bytes AFTER the existing physical download/writeback.
    pub(in crate::native::replay) fn audit_written_buffers(
        &mut self,
        runtime: &Runtime,
        ranges: &[(u64, u64, u64)],
    ) {
        if !self.audit.enabled() {
            return;
        }
        for &(gpu, offset, size) in ranges {
            if !self.audit.enabled()
                || !self.audit.first(format!(
                    "buffer-out:{}:{gpu}:{offset}:{size}",
                    self.audit.pipeline
                ))
            {
                continue;
            }
            let Some(pool) = self.pools.by_id(gpu) else {
                continue;
            };
            let serial = pool.shadow.span.serial;
            let storage_offset = pool.storage_offset(offset);
            match storage_offset.and_then(|offset| runtime.gpu_storage_read(serial, offset, size.min(SAMPLE as u64) as usize)) {
                Ok(bytes) => self.audit.line(format!("buffer-writeback pipeline={} pool={serial} gpu={gpu} offset={offset:#x} size={size:#x} sampled_bytes={} prefix_raw_nonzero={} prefix_raw_min={:?} prefix_raw_max={:?} prefix_hex={}", self.audit.pipeline, bytes.len(), bytes.iter().filter(|&&b| b != 0).count(), bytes.iter().min(), bytes.iter().max(), hex(&bytes))),
                Err(error) => self.audit.line(format!("buffer-writeback gpu={gpu} observation_unavailable={error:?}")),
            }
        }
    }
}
