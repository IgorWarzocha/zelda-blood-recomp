//! Record the 29 FSR 4.1.1 dispatches into the caller's command buffer.
//!
//! The caller submits that buffer. This module does not submit or present.

use ash::vk;

use crate::assets::asset_set;
use crate::constants;
use crate::device::{Built, Upscaler};
use crate::error::Error;
use crate::passes::{self, PASSES};

pub struct View {
    pub image: vk::Image,
    pub view: vk::ImageView,
    pub width: u32,
    pub height: u32,
}

pub struct Frame {
    pub command: vk::CommandBuffer,
    pub color: View,
    pub depth: View,
    pub motion: View,
    pub output: View,
    pub render_width: u32,
    pub render_height: u32,
    pub jitter: [f32; 2],
    pub motion_scale: [f32; 2],
    pub pre_exposure: f32,
    pub sharpness: f32,
    pub sharpen: bool,
    pub reset: bool,
    pub auto_exposure: bool,
    pub ultra_performance: bool,
}

impl Upscaler {
    pub fn record(&mut self, frame: &Frame) -> Result<(), Error> {
        check_frame(frame)?;
        let Upscaler { built, gpu } = self;
        let Some(built) = built.as_mut() else {
            return Err(Error::Record(
                "build the matching FSR context after retiring its previous GPU work".into(),
            ));
        };
        let wanted = asset_set(
            frame.output.width,
            frame.output.height,
            frame.ultra_performance,
        );
        if wanted != built.set
            || frame.output.width != built.out_w
            || frame.output.height != built.out_h
        {
            return Err(Error::Record(
                "build the matching FSR context after retiring its previous GPU work".into(),
            ));
        }
        let reset = frame.reset
            || !built.uploaded
            || built.previous_render != (frame.render_width, frame.render_height);
        let device = gpu.device();
        let push = gpu.push;
        if !built.uploaded {
            upload(device, built, frame.command)?;
        }
        if reset {
            clear_history(device, built, frame.command);
            built.previous_pre_exposure = 0.0;
        }
        let pack = constants::pack(
            (frame.output.width, frame.output.height),
            (frame.render_width, frame.render_height),
            frame.jitter,
            frame.motion_scale,
            frame.pre_exposure,
            built.previous_pre_exposure,
            reset,
            frame.sharpen,
            frame.sharpness,
        );
        let align = gpu.align();
        let ring = built.frame_index % 8;
        let slot = ring * 4 * align;
        write_ubo(built, slot, align, &pack)?;
        built.previous_pre_exposure = frame.pre_exposure;
        for name in PASSES {
            if (name == "spd" && !frame.auto_exposure) || (name == "rcas" && !frame.sharpen) {
                continue;
            }
            dispatch_pass(device, push, built, frame, name, slot, align)?;
            compute_barrier(device, frame.command);
        }
        built.frame_index = built.frame_index.saturating_add(1);
        built.previous_render = (frame.render_width, frame.render_height);
        Ok(())
    }
}

fn check_frame(frame: &Frame) -> Result<(), Error> {
    let images = [&frame.color, &frame.depth, &frame.motion, &frame.output];
    if frame.command == vk::CommandBuffer::null()
        || images
            .iter()
            .any(|view| view.image == vk::Image::null() || view.view == vk::ImageView::null())
    {
        return Err(Error::Record(
            "FSR requires real scene color, depth, motion, and a separate output".into(),
        ));
    }
    if frame.output.image == frame.color.image
        || frame.output.image == frame.depth.image
        || frame.output.image == frame.motion.image
    {
        return Err(Error::Record(
            "FSR requires real scene color, depth, motion, and a separate output".into(),
        ));
    }
    let ow = frame.output.width;
    let oh = frame.output.height;
    let rw = frame.render_width;
    let rh = frame.render_height;
    if ow == 0 || oh == 0 || rw == 0 || rh == 0 || rw > ow || rh > oh || ow > 3840 || oh > 2160 {
        return Err(Error::Record(format!(
            "unsupported size {rw}x{rh} -> {ow}x{oh}"
        )));
    }
    for input in [&frame.color, &frame.depth, &frame.motion] {
        if input.width < rw || input.height < rh {
            return Err(Error::Record(
                "FSR input is smaller than its render extent".into(),
            ));
        }
    }
    let finite = frame
        .jitter
        .iter()
        .chain(frame.motion_scale.iter())
        .all(|value| value.is_finite());
    if !finite
        || !frame.pre_exposure.is_finite()
        || frame.pre_exposure <= 0.0
        || !frame.sharpness.is_finite()
        || !(0.0..=1.0).contains(&frame.sharpness)
    {
        return Err(Error::Record("invalid FSR temporal constants".into()));
    }
    Ok(())
}

fn upload(
    device: &ash::Device,
    built: &mut Built,
    command: vk::CommandBuffer,
) -> Result<(), Error> {
    let mut barriers = Vec::new();
    for image in &built.images {
        barriers.push(image_barrier(
            image.raw(),
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::GENERAL,
        ));
    }
    let info = vk::DependencyInfo::default().image_memory_barriers(&barriers);
    unsafe { device.cmd_pipeline_barrier2(command, &info) };
    let range = color_range();
    let zero = vk::ClearColorValue {
        float32: [0.0, 0.0, 0.0, 0.0],
    };
    let one = vk::ClearColorValue {
        float32: [1.0, 1.0, 1.0, 1.0],
    };
    for image in &built.images {
        let color = if image.role == "exposure_identity" {
            one
        } else {
            zero
        };
        unsafe {
            device.cmd_clear_color_image(
                command,
                image.raw(),
                vk::ImageLayout::GENERAL,
                &color,
                &[range],
            )
        };
    }
    if let Some(scratch) = built.buffer("scratch") {
        unsafe { device.cmd_fill_buffer(command, scratch.buffer, 0, vk::WHOLE_SIZE, 0) };
    }
    let (Some(staging), Some(initializer)) = (built.buffer("staging"), built.buffer("initializer"))
    else {
        return Err(Error::Record("initializer buffers are missing".into()));
    };
    let copy = vk::BufferCopy {
        src_offset: 0,
        dst_offset: 0,
        size: 131_072,
    };
    unsafe { device.cmd_copy_buffer(command, staging.buffer, initializer.buffer, &[copy]) };
    memory_barrier(device, command);
    built.uploaded = true;
    Ok(())
}

fn clear_history(device: &ash::Device, built: &Built, command: vk::CommandBuffer) {
    // Clears overwrite earlier shader reads and writes, not another dispatch.
    dependency_barrier(
        device,
        command,
        vk::PipelineStageFlags2::TRANSFER | vk::PipelineStageFlags2::COMPUTE_SHADER,
        vk::AccessFlags2::TRANSFER_WRITE | vk::AccessFlags2::SHADER_WRITE,
        vk::PipelineStageFlags2::TRANSFER,
        vk::AccessFlags2::TRANSFER_WRITE,
    );
    let range = color_range();
    let zero = vk::ClearColorValue {
        float32: [0.0, 0.0, 0.0, 0.0],
    };
    for role in ["recurrent", "history", "reprojected"] {
        if let Some(image) = built.image(role) {
            unsafe {
                device.cmd_clear_color_image(
                    command,
                    image.raw(),
                    vk::ImageLayout::GENERAL,
                    &zero,
                    &[range],
                )
            };
        }
    }
    memory_barrier(device, command);
}

fn write_ubo(
    built: &Built,
    slot: u64,
    align: u64,
    pack: &crate::constants::Pack,
) -> Result<(), Error> {
    let Some(ubo) = built.buffer("ubo") else {
        return Err(Error::Record("constant buffer is missing".into()));
    };
    if ubo.mapped.is_null() {
        return Err(Error::Record("constant buffer is not mapped".into()));
    }
    unsafe {
        copy_at(ubo.mapped, slot, &pack.mlsr);
        copy_at(ubo.mapped, slot + align, &pack.spd);
        copy_at(ubo.mapped, slot + align * 2, &pack.rcas);
    }
    Ok(())
}

unsafe fn copy_at(base: *mut u8, offset: u64, bytes: &[u8]) {
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), base.add(offset as usize), bytes.len());
    }
}

fn dispatch_pass(
    device: &ash::Device,
    push: crate::device::PushFn,
    built: &Built,
    frame: &Frame,
    name: &str,
    slot: u64,
    align: u64,
) -> Result<(), Error> {
    let Some(pass) = built.passes.iter().find(|pass| pass.name == name) else {
        return Err(Error::Record(format!("missing pass {name}")));
    };
    let mut images = Vec::new();
    let mut buffers = Vec::new();
    let mut writes = Vec::new();
    for binding in &pass.bindings {
        if binding.kind == vk::DescriptorType::SAMPLER {
            continue;
        }
        let mut write = vk::WriteDescriptorSet::default()
            .dst_binding(binding.binding)
            .descriptor_count(1)
            .descriptor_type(binding.kind);
        if let Some(view) = image_for(built, frame, &binding.name) {
            images.push(
                vk::DescriptorImageInfo::default()
                    .image_view(view)
                    .image_layout(vk::ImageLayout::GENERAL),
            );
            write.descriptor_type = binding.kind;
        } else if let Some((buffer, offset, range)) =
            buffer_for(built, &binding.name, slot, align, &pack_sizes())
        {
            buffers.push(vk::DescriptorBufferInfo {
                buffer,
                offset,
                range,
            });
            write.descriptor_type = binding.kind;
        } else {
            return Err(Error::Record(format!(
                "{name}: unknown resource {}",
                binding.name
            )));
        }
        writes.push(write);
    }
    for (index, write) in writes.iter_mut().enumerate() {
        if write.descriptor_type == vk::DescriptorType::UNIFORM_BUFFER
            || write.descriptor_type == vk::DescriptorType::STORAGE_BUFFER
        {
            write.p_buffer_info = &buffers[index.min(buffers.len().saturating_sub(1))];
        } else {
            write.p_image_info = &images[index.min(images.len().saturating_sub(1))];
        }
    }
    // Pointers above alias the vectors. Rebuild them in order so each write points at its own info.
    bind_infos(&mut writes, &images, &buffers);
    unsafe {
        device.cmd_bind_pipeline(frame.command, vk::PipelineBindPoint::COMPUTE, pass.pipeline);
        push(
            frame.command,
            vk::PipelineBindPoint::COMPUTE,
            pass.layout,
            0,
            writes.len() as u32,
            writes.as_ptr(),
        );
    }
    let groups = passes::dispatch_groups(
        name,
        (frame.output.width, frame.output.height),
        (frame.render_width, frame.render_height),
        pass.local_x,
    )
    .ok_or_else(|| Error::Record(format!("{name}: no group count")))?;
    unsafe { device.cmd_dispatch(frame.command, groups.0.max(1), groups.1.max(1), 1) };
    Ok(())
}

fn bind_infos(
    writes: &mut [vk::WriteDescriptorSet],
    images: &[vk::DescriptorImageInfo],
    buffers: &[vk::DescriptorBufferInfo],
) {
    let mut image_index = 0;
    let mut buffer_index = 0;
    for write in writes {
        if write.descriptor_type == vk::DescriptorType::UNIFORM_BUFFER
            || write.descriptor_type == vk::DescriptorType::STORAGE_BUFFER
        {
            write.p_buffer_info = &buffers[buffer_index];
            buffer_index += 1;
        } else {
            write.p_image_info = &images[image_index];
            image_index += 1;
        }
    }
}

fn pack_sizes() -> (u64, u64, u64) {
    (std::mem::size_of::<constants::Pack>() as u64, 0, 0)
}

fn buffer_for(
    built: &Built,
    name: &str,
    slot: u64,
    align: u64,
    _sizes: &(u64, u64, u64),
) -> Option<(vk::Buffer, u64, u64)> {
    let (role, offset, range) = match name {
        "ScratchBuffer" => ("scratch", 0, vk::WHOLE_SIZE),
        "InitializerBuffer" => ("initializer", 0, vk::WHOLE_SIZE),
        "MLSR_Optimized_Constants" => ("ubo", slot, std::mem::size_of::<[u8; 104]>() as u64),
        "AutoExposureSPDConstants" => ("ubo", slot + align, std::mem::size_of::<[u8; 32]>() as u64),
        "cbRCAS" => (
            "ubo",
            slot + align * 2,
            std::mem::size_of::<[u8; 32]>() as u64,
        ),
        "CsTensorSizes" => ("tensor", 0, 272),
        _ => return None,
    };
    Some((built.buffer(role)?.buffer, offset, range))
}

fn image_for(built: &Built, frame: &Frame, name: &str) -> Option<vk::ImageView> {
    let exposure = if frame.auto_exposure {
        built.image("exposure")?.view
    } else {
        built.image("exposure_identity")?.view
    };
    let mlsr_or_output = if frame.sharpen {
        built.image("mlsr")?.view
    } else {
        frame.output.view
    };
    Some(match name {
        "r_input_color" => frame.color.view,
        "r_velocity" => frame.motion.view,
        "r_depth" => frame.depth.view,
        "r_history_color" | "rw_history_color" => built.image("history")?.view,
        "r_reprojected_color" | "rw_reprojected_color" => built.image("reprojected")?.view,
        "r_recurrent_0" | "rw_recurrent_0" => built.image("recurrent")?.view,
        "r_auto_exposure_texture" => exposure,
        "rw_auto_exposure_texture" => built.image("exposure")?.view,
        "rw_spd_global_atomic" => built.image("spd_atomic")?.view,
        "rw_autoexp_mip_5" => built.image("spd_mip5")?.view,
        "rw_mlsr_output_color" => mlsr_or_output,
        "r_rcas_input" => built.image("mlsr")?.view,
        "rw_rcas_output" => frame.output.view,
        _ => return None,
    })
}

fn image_barrier(
    image: vk::Image,
    old: vk::ImageLayout,
    new: vk::ImageLayout,
) -> vk::ImageMemoryBarrier2<'static> {
    vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::TOP_OF_PIPE)
        .dst_stage_mask(vk::PipelineStageFlags2::TRANSFER)
        .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
        .old_layout(old)
        .new_layout(new)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(color_range())
}

fn memory_barrier(device: &ash::Device, command: vk::CommandBuffer) {
    dependency_barrier(
        device,
        command,
        vk::PipelineStageFlags2::TRANSFER | vk::PipelineStageFlags2::COMPUTE_SHADER,
        vk::AccessFlags2::TRANSFER_WRITE | vk::AccessFlags2::SHADER_WRITE,
        vk::PipelineStageFlags2::COMPUTE_SHADER,
        vk::AccessFlags2::SHADER_READ | vk::AccessFlags2::SHADER_WRITE,
    );
}

fn compute_barrier(device: &ash::Device, command: vk::CommandBuffer) {
    dependency_barrier(
        device,
        command,
        vk::PipelineStageFlags2::COMPUTE_SHADER,
        vk::AccessFlags2::SHADER_WRITE,
        vk::PipelineStageFlags2::COMPUTE_SHADER,
        vk::AccessFlags2::SHADER_READ | vk::AccessFlags2::SHADER_WRITE,
    );
}

fn dependency_barrier(
    device: &ash::Device,
    command: vk::CommandBuffer,
    source: vk::PipelineStageFlags2,
    source_access: vk::AccessFlags2,
    destination: vk::PipelineStageFlags2,
    destination_access: vk::AccessFlags2,
) {
    let barrier = vk::MemoryBarrier2::default()
        .src_stage_mask(source)
        .dst_stage_mask(destination)
        .src_access_mask(source_access)
        .dst_access_mask(destination_access);
    let info = vk::DependencyInfo::default().memory_barriers(std::slice::from_ref(&barrier));
    unsafe { device.cmd_pipeline_barrier2(command, &info) };
}

fn color_range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    }
}
