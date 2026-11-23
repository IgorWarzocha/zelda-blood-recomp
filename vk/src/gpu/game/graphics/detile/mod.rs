//! Queue-ordered Switch 2 GOB detiling and guest storage conversion.
mod direct;
mod pipeline;
mod words;
use super::super::GameRenderer;
use crate::Error;
use ash::vk;
pub use words::TextureRetileWords;

/// Device-only packed alias shader; pipeline and resources belong to the caller.
pub const TILED_ALIAS_SPIRV: &[u8] = include_bytes!("alias.comp.spv");

#[derive(Default)]
pub(super) struct Detiler {
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
    descriptors: vk::DescriptorSetLayout,
}

/// One full mip/layer. Rows and slices count compressed blocks, not pixels.
#[derive(Clone, Copy)]
pub struct TextureDetile {
    pub base: u64,
    pub row_bytes: u32,
    pub rows: u32,
    pub slices: u32,
    pub tile_h: u32,
    pub tile_d: u32,
    /// Zero selects GOB storage; otherwise the guest linear row pitch.
    pub stride: u32,
    /// 0 raw, 1 RGB expansion, 2 D24-to-float, 3 D32S8 depth, 4 stencil,
    /// 5 reverse raw linear-to-tiled (byte insertion needs a zeroed target).
    pub mode: u32,
    pub component: u32,
    pub alpha: u32,
    pub pixel_bytes: u32,
    pub output_row: u32,
}

impl Detiler {
    pub(super) fn destroy(&mut self, device: &ash::Device) {
        unsafe {
            device.destroy_pipeline(self.pipeline, None);
            device.destroy_pipeline_layout(self.layout, None);
            device.destroy_descriptor_set_layout(self.descriptors, None);
        }
        *self = Self::default();
    }
}

impl GameRenderer {
    /// Reverse the raw GOB transform without CPU scatter. The caller owns the
    /// zeroed tiled scratch, exact texel coverage and canonical publication.
    pub fn retile_texture_buffer(
        &mut self,
        source: u64,
        allocation: u64,
        target: u64,
        p: &TextureDetile,
    ) -> Result<(), Error> {
        if p.mode != 5 {
            return Err(Error::Unsupported);
        }
        self.detile_texture_buffer(source, 0, allocation, target, p)
    }

    /// Source publication and both buffers remain owned by the normal recorder.
    /// No submission/completion wait is introduced between detiling and upload.
    pub fn detile_texture_buffer(
        &mut self,
        source: u64,
        offset: u64,
        allocation: u64,
        target: u64,
        p: &TextureDetile,
    ) -> Result<(), Error> {
        self.detile_texture_buffer_at(source, offset, allocation, target, 0, None, None, p)
    }

    fn detile_texture_buffer_at(
        &mut self,
        source: u64,
        offset: u64,
        allocation: u64,
        target: u64,
        target_offset: u64,
        target_writes: Option<&[(u64, u64)]>,
        schedule: Option<words::Schedule>,
        p: &TextureDetile,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let reverse = p.mode == 5;
        if (reverse && offset != 0) || (schedule.is_some() && !reverse) {
            return Err(Error::Unsupported);
        }
        let limits = &self.adapter.limits;
        let alignment = limits.min_storage_buffer_offset_alignment.max(4);
        let aligned = offset / alignment * alignment;
        let delta = offset - aligned;
        let target_aligned = target_offset / alignment * alignment;
        let target_delta = target_offset - target_aligned;
        let base = p
            .base
            .checked_add(if reverse { target_delta } else { delta })
            .and_then(|v| u32::try_from(v).ok())
            .ok_or(Error::Unsupported)?;
        let size = u64::from(p.output_row)
            .checked_mul(u64::from(p.rows))
            .and_then(|v| v.checked_mul(u64::from(p.slices)))
            .filter(|&v| v > 0 && v <= u64::from(u32::MAX) - 3)
            .ok_or(Error::Unsupported)?;
        let padded = (size + 3) & !3;
        let dispatch_size = schedule.map_or(size, |s| u64::from(s.words) * 4);
        if dispatch_size == 0 || dispatch_size > size {
            return Err(Error::Unsupported);
        }
        // Validate in 64 bits before the shader uses 32-bit allocation-relative
        // addresses. Tiled footprints include GOB padding exactly as the guest
        // layout does; compressed blocks simply supply byte rows here.
        let footprint = if p.stride != 0 {
            if p.slices != 1 || p.stride < p.row_bytes {
                return Err(Error::Unsupported);
            }
            u64::from(p.rows.saturating_sub(1)) * u64::from(p.stride) + u64::from(p.row_bytes)
        } else if p.tile_h <= 15 && p.tile_d <= 15 {
            let bh = 1u64 << p.tile_h;
            let bd = 1u64 << p.tile_d;
            u64::from(p.row_bytes)
                .div_ceil(64)
                .checked_mul(u64::from(p.rows).div_ceil(8 * bh))
                .and_then(|v| v.checked_mul(u64::from(p.slices).div_ceil(bd)))
                .and_then(|v| v.checked_mul(512 * bh * bd))
                .ok_or(Error::Unsupported)?
        } else {
            return Err(Error::Unsupported);
        };
        let expected_row = match p.mode {
            0 | 5 => Some(p.row_bytes),
            1 if matches!(p.component, 1 | 2 | 4) && p.row_bytes % (3 * p.component) == 0 => {
                (p.row_bytes / 3).checked_mul(4)
            }
            2 | 3 | 4 if matches!(p.pixel_bytes, 4 | 8) && p.row_bytes % p.pixel_bytes == 0 => {
                (p.row_bytes / p.pixel_bytes).checked_mul(if p.mode == 4 { 1 } else { 4 })
            }
            _ => None,
        };
        if expected_row != Some(p.output_row)
            || p.base.checked_add(footprint).is_none_or(|v| v > allocation)
        {
            return Err(Error::Unsupported);
        }
        let src = self.buffers.get(&source).ok_or(Error::Missing)?;
        let dst = self.buffers.get(&target).ok_or(Error::Missing)?;
        let source_size = if let Some(schedule) = schedule {
            if u64::from(schedule.first) * 4 < padded || schedule.count == 0 {
                return Err(Error::Unsupported);
            }
            u64::from(schedule.first) * 4 + u64::from(schedule.count) * 8
        } else if reverse {
            padded
        } else {
            allocation
        };
        let range = source_size.checked_add(delta).ok_or(Error::Memory)?;
        let target_range = if reverse {
            allocation.checked_add(3).ok_or(Error::Memory)? & !3
        } else {
            padded
        }
        .checked_add(target_delta)
        .ok_or(Error::Memory)?;
        if source == target
            || offset.checked_add(source_size).is_none_or(|v| v > src.size)
            || target_aligned
                .checked_add(target_range)
                .is_none_or(|v| v > dst.size)
            || p.tile_h > 15
            || p.tile_d > 15
            || p.row_bytes == 0
            || p.rows == 0
            || p.slices == 0
            || p.mode > 5
            || range > u64::from(limits.max_storage_buffer_range)
            || target_range > u64::from(limits.max_storage_buffer_range)
        {
            return Err(Error::Unsupported);
        }
        // A uint load may cover the final byte's word, never another allocation.
        let range = range.checked_add(3).map(|v| v & !3).ok_or(Error::Memory)?;
        if aligned + range > src.size || range > u64::from(limits.max_storage_buffer_range) {
            return Err(Error::Unsupported);
        }
        let handles = [src.buffer, dst.buffer];
        let device = self.logical.device.clone();
        self.graphics.detiler.prepare(
            &device,
            &self.logical.pipeline_cache,
            super::DeviceComputeCapture::new(
                self.logical.pipeline_capture.as_ref(),
                None,
                "vk.detile",
            ),
        )?;
        let detiler = &self.graphics.detiler;
        let (pipeline, layout, descriptors) =
            (detiler.pipeline, detiler.layout, detiler.descriptors);
        let lease = self.allocate_descriptor_set(
            descriptors,
            &[vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(2)],
        )?;
        let result = (|| {
            let set = lease.set;
            let infos = [
                vk::DescriptorBufferInfo::default()
                    .buffer(handles[0])
                    .offset(aligned)
                    .range(range),
                vk::DescriptorBufferInfo::default()
                    .buffer(handles[1])
                    .offset(target_aligned)
                    .range(target_range),
            ];
            let writes: Vec<_> = infos
                .iter()
                .enumerate()
                .map(|(i, info)| {
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(i as u32)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .buffer_info(std::slice::from_ref(info))
                })
                .collect();
            unsafe {
                device.update_descriptor_sets(&writes, &[]);
            }
            let command = self.begin_graphics()?;
            self.note_buffer_ranges([(source, offset, source_size)])?;
            self.note_buffer_uses([target]);
            let mut accesses = vec![self.buffer_range_access(
                source,
                aligned,
                range,
                vk::PipelineStageFlags2::COMPUTE_SHADER,
                false,
            )];
            if let Some(writes) = target_writes {
                // The direct aligned mode has no byte insertion or accesses
                // outside these complete texel words. Preserve independent
                // padding/alias hazards instead of declaring the whole pool.
                accesses.extend(writes.iter().map(|&(at, size)| {
                    self.buffer_range_access(
                        target,
                        at,
                        size,
                        vk::PipelineStageFlags2::COMPUTE_SHADER,
                        true,
                    )
                }));
            } else {
                accesses.push(self.buffer_range_access(
                    target,
                    target_aligned,
                    target_range,
                    vk::PipelineStageFlags2::COMPUTE_SHADER,
                    true,
                ));
            }
            self.order_accesses(command, accesses);
            unsafe {
                device.cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, pipeline);
                device.cmd_bind_descriptor_sets(
                    command,
                    vk::PipelineBindPoint::COMPUTE,
                    layout,
                    0,
                    &[set],
                    &[],
                );
            }
            let words = dispatch_size.div_ceil(4);
            let mut first = 0;
            while first < words {
                let count = (words - first).min(65535 * 64);
                let params = [
                    base,
                    p.row_bytes,
                    p.rows,
                    p.slices,
                    p.tile_h,
                    p.tile_d,
                    p.stride,
                    if schedule.is_some() { 6 } else { p.mode },
                    schedule.map_or(p.component, |s| s.first),
                    schedule.map_or(p.alpha, |s| s.count),
                    p.pixel_bytes,
                    p.output_row,
                    dispatch_size as u32,
                    first as u32,
                ];
                let push: Vec<u8> = params.iter().flat_map(|v| v.to_ne_bytes()).collect();
                unsafe {
                    device.cmd_push_constants(
                        command,
                        layout,
                        vk::ShaderStageFlags::COMPUTE,
                        0,
                        &push,
                    );
                    device.cmd_dispatch(command, count.div_ceil(64) as u32, 1, 1);
                }
                first += count;
            }
            self.finish_graphics()
        })();
        self.retain_descriptor_set(lease);
        result
    }
}
