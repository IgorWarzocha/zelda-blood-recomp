//! Consume camera-derived temporal values on the renderer's GPU timeline.
use crate::{
    Error,
    device::{Built, PassGpu, PushFn},
    reflect::{Binding, Reflection},
};
use ash::vk;

/// A 16-byte std430 block: `[f32 jitter_x, f32 jitter_y, u32 reset, u32 reserved]`.
/// Jitter is finite and in render pixels; reset is 0 or 1 from real camera state.
/// The buffer requires STORAGE_BUFFER usage and must remain stable until FSR
/// completes. Its offset must meet minStorageBufferOffsetAlignment. The producer
/// must publish writes on this queue before record (including ownership transfer
/// for another queue). FSR inserts the compute/transfer-write consumer barrier.
pub struct GpuTemporal {
    pub buffer: vk::Buffer,
    pub offset: u64,
}

pub(crate) fn pipeline(
    device: &ash::Device,
    sampler: vk::Sampler,
    observer: Option<&dyn crate::ComputeObserver>,
) -> Result<PassGpu, Error> {
    let bytes = include_bytes!(concat!(env!("OUT_DIR"), "/temporal.comp.spv"));
    let words: Vec<_> = bytes
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect();
    let bindings = (0..5)
        .map(|binding| Binding {
            binding,
            kind: if binding < 2 {
                vk::DescriptorType::STORAGE_BUFFER
            } else {
                vk::DescriptorType::STORAGE_IMAGE
            },
            name: String::new(),
        })
        .collect();
    let reflection = Reflection {
        entry: "main".into(),
        local_size: [16, 16, 1],
        bindings,
        matrices: false,
    };
    crate::device::pipeline::pass_pipeline(
        device,
        "temporal",
        &words,
        &reflection,
        sampler,
        observer,
    )
}

pub(crate) fn record(
    device: &ash::Device,
    push: PushFn,
    built: &Built,
    command: vk::CommandBuffer,
    temporal: &GpuTemporal,
    slot: u64,
) -> Result<(), Error> {
    let pass = built
        .passes
        .iter()
        .find(|p| p.name == "temporal")
        .ok_or_else(|| Error::Record("GPU temporal pipeline is missing".into()))?;
    let ubo = built
        .buffer("ubo")
        .ok_or_else(|| Error::Record("constant buffer is missing".into()))?;
    let buffers = [
        vk::DescriptorBufferInfo {
            buffer: temporal.buffer,
            offset: temporal.offset,
            range: 16,
        },
        vk::DescriptorBufferInfo {
            buffer: ubo.buffer,
            offset: slot,
            range: 104,
        },
    ];
    let mut images = Vec::new();
    for role in ["recurrent", "history", "reprojected"] {
        let image = built
            .image(role)
            .ok_or_else(|| Error::Record(format!("missing history {role}")))?;
        images.push(
            vk::DescriptorImageInfo::default()
                .image_view(image.view)
                .image_layout(vk::ImageLayout::GENERAL),
        );
    }
    let mut writes = Vec::new();
    for (binding, info) in buffers.iter().enumerate() {
        writes.push(
            vk::WriteDescriptorSet::default()
                .dst_binding(binding as u32)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(info)),
        );
    }
    for (binding, info) in images.iter().enumerate() {
        writes.push(
            vk::WriteDescriptorSet::default()
                .dst_binding(binding as u32 + 2)
                .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                .image_info(std::slice::from_ref(info)),
        );
    }
    let barrier = vk::MemoryBarrier2::default()
        .src_stage_mask(
            vk::PipelineStageFlags2::COMPUTE_SHADER
                | vk::PipelineStageFlags2::TRANSFER
                | vk::PipelineStageFlags2::HOST,
        )
        .src_access_mask(
            vk::AccessFlags2::SHADER_READ
                | vk::AccessFlags2::SHADER_WRITE
                | vk::AccessFlags2::TRANSFER_WRITE
                | vk::AccessFlags2::HOST_WRITE,
        )
        .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
        .dst_access_mask(vk::AccessFlags2::SHADER_READ | vk::AccessFlags2::SHADER_WRITE);
    let dependency = vk::DependencyInfo::default().memory_barriers(std::slice::from_ref(&barrier));
    unsafe {
        device.cmd_pipeline_barrier2(command, &dependency);
        device.cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, pass.pipeline);
        push(
            command,
            vk::PipelineBindPoint::COMPUTE,
            pass.layout,
            0,
            writes.len() as u32,
            writes.as_ptr(),
        );
        device.cmd_dispatch(
            command,
            crate::passes::ceil_div(built.out_w, 16),
            crate::passes::ceil_div(built.out_h, 16),
            1,
        );
    }
    Ok(())
}
