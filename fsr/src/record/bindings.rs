//! FSR pass descriptor binding and dispatch recording.
use super::Frame;
use crate::{device::Built, error::Error, passes};
use ash::vk;

pub(super) fn dispatch_pass(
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
        } else if let Some((buffer, offset, range)) = buffer_for(built, &binding.name, slot, align)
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

fn buffer_for(built: &Built, name: &str, slot: u64, align: u64) -> Option<(vk::Buffer, u64, u64)> {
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
