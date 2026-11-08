//! Record one presented frame: draw, dispatch, and copy.

use ash::vk;

use super::buffer::Buffer;
use super::dispatch;
use super::draw;
use super::pipeline::Pipelines;
use super::sync;
use super::target::ColorTarget;
use crate::error::Error;

pub(super) struct Recorded {
    pub(super) direct_view: Option<vk::ImageView>,
}

pub(super) fn record(
    device: &ash::Device,
    command: vk::CommandBuffer,
    target: &mut ColorTarget,
    readback: &Buffer,
    stamp: &Buffer,
    pipelines: &Pipelines,
    swap_image: vk::Image,
    swap_extent: vk::Extent2D,
    swap_format: vk::Format,
    copy_to_swap: bool,
) -> Result<Recorded, Error> {
    transition_target(
        device,
        command,
        target,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
    );
    draw::triangle(
        device,
        command,
        pipelines.graphics,
        target.view,
        target.extent,
        3,
        [1.0, 0.0, 1.0, 1.0],
    );
    sync::buffer(
        device,
        command,
        stamp.buffer,
        vk::PipelineStageFlags2::NONE,
        vk::PipelineStageFlags2::COMPUTE_SHADER,
        vk::AccessFlags2::NONE,
        vk::AccessFlags2::SHADER_WRITE,
    );
    dispatch::stamp(
        device,
        command,
        pipelines.compute,
        pipelines.compute_layout,
        pipelines.set,
        [1, 1, 1],
    );
    sync::buffer(
        device,
        command,
        stamp.buffer,
        vk::PipelineStageFlags2::COMPUTE_SHADER,
        vk::PipelineStageFlags2::HOST,
        vk::AccessFlags2::SHADER_WRITE,
        vk::AccessFlags2::HOST_READ,
    );
    transition_target(
        device,
        command,
        target,
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
    );
    sync::buffer(
        device,
        command,
        readback.buffer,
        vk::PipelineStageFlags2::NONE,
        vk::PipelineStageFlags2::TRANSFER,
        vk::AccessFlags2::NONE,
        vk::AccessFlags2::TRANSFER_WRITE,
    );
    copy_image(device, command, target, readback);
    sync::buffer(
        device,
        command,
        readback.buffer,
        vk::PipelineStageFlags2::TRANSFER,
        vk::PipelineStageFlags2::HOST,
        vk::AccessFlags2::TRANSFER_WRITE,
        vk::AccessFlags2::HOST_READ,
    );
    let direct_view = if copy_to_swap {
        blit_or_copy(
            device,
            command,
            target,
            swap_image,
            swap_extent,
            swap_format,
        );
        None
    } else if swap_format == pipelines.format {
        Some(draw_swapchain(
            device,
            command,
            pipelines,
            swap_image,
            swap_extent,
            swap_format,
        )?)
    } else {
        return Err(Error::Surface);
    };
    Ok(Recorded { direct_view })
}

fn draw_swapchain(
    device: &ash::Device,
    command: vk::CommandBuffer,
    pipelines: &Pipelines,
    swap_image: vk::Image,
    swap_extent: vk::Extent2D,
    swap_format: vk::Format,
) -> Result<vk::ImageView, Error> {
    let view = super::target::view(
        device,
        swap_image,
        swap_format,
        vk::ImageViewType::TYPE_2D,
        1,
        1,
    )?;
    sync::image(
        device,
        command,
        swap_image,
        vk::ImageLayout::UNDEFINED,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        vk::PipelineStageFlags2::NONE,
        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        vk::AccessFlags2::NONE,
        vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        1,
        1,
    );
    draw::triangle(
        device,
        command,
        pipelines.graphics,
        view,
        swap_extent,
        3,
        [1.0, 0.0, 1.0, 1.0],
    );
    sync::image(
        device,
        command,
        swap_image,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        vk::ImageLayout::PRESENT_SRC_KHR,
        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        vk::PipelineStageFlags2::NONE,
        vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        vk::AccessFlags2::NONE,
        1,
        1,
    );
    Ok(view)
}

fn transition_target(
    device: &ash::Device,
    command: vk::CommandBuffer,
    target: &mut ColorTarget,
    next: vk::ImageLayout,
) {
    let (src_stage, src_access) = match target.layout {
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL => (
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        ),
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL => (
            vk::PipelineStageFlags2::TRANSFER,
            vk::AccessFlags2::TRANSFER_READ,
        ),
        _ => (vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE),
    };
    let (dst_stage, dst_access) = match next {
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL => (
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        ),
        _ => (
            vk::PipelineStageFlags2::TRANSFER,
            vk::AccessFlags2::TRANSFER_READ,
        ),
    };
    sync::image(
        device,
        command,
        target.image,
        target.layout,
        next,
        src_stage,
        dst_stage,
        src_access,
        dst_access,
        1,
        1,
    );
    target.layout = next;
}

fn copy_image(
    device: &ash::Device,
    command: vk::CommandBuffer,
    target: &ColorTarget,
    readback: &Buffer,
) {
    let region = vk::BufferImageCopy::default()
        .image_subresource(layers())
        .image_extent(vk::Extent3D {
            width: target.extent.width,
            height: target.extent.height,
            depth: 1,
        });
    unsafe {
        device.cmd_copy_image_to_buffer(
            command,
            target.image,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            readback.buffer,
            std::slice::from_ref(&region),
        )
    };
}

fn blit_or_copy(
    device: &ash::Device,
    command: vk::CommandBuffer,
    target: &ColorTarget,
    swap_image: vk::Image,
    swap_extent: vk::Extent2D,
    swap_format: vk::Format,
) {
    sync::image(
        device,
        command,
        swap_image,
        vk::ImageLayout::UNDEFINED,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        vk::PipelineStageFlags2::NONE,
        vk::PipelineStageFlags2::TRANSFER,
        vk::AccessFlags2::NONE,
        vk::AccessFlags2::TRANSFER_WRITE,
        1,
        1,
    );
    let same = target.extent == swap_extent && swap_format == super::target::COLOR_FORMAT;
    if same {
        let region = vk::ImageCopy::default()
            .src_subresource(layers())
            .dst_subresource(layers())
            .extent(vk::Extent3D {
                width: target.extent.width,
                height: target.extent.height,
                depth: 1,
            });
        unsafe {
            device.cmd_copy_image(
                command,
                target.image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                swap_image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                std::slice::from_ref(&region),
            )
        };
    } else {
        let blit = vk::ImageBlit::default()
            .src_subresource(layers())
            .src_offsets([
                vk::Offset3D::default(),
                vk::Offset3D {
                    x: target.extent.width as i32,
                    y: target.extent.height as i32,
                    z: 1,
                },
            ])
            .dst_subresource(layers())
            .dst_offsets([
                vk::Offset3D::default(),
                vk::Offset3D {
                    x: swap_extent.width as i32,
                    y: swap_extent.height as i32,
                    z: 1,
                },
            ]);
        unsafe {
            device.cmd_blit_image(
                command,
                target.image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                swap_image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                std::slice::from_ref(&blit),
                vk::Filter::NEAREST,
            )
        };
    }
    sync::image(
        device,
        command,
        swap_image,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        vk::ImageLayout::PRESENT_SRC_KHR,
        vk::PipelineStageFlags2::TRANSFER,
        vk::PipelineStageFlags2::NONE,
        vk::AccessFlags2::TRANSFER_WRITE,
        vk::AccessFlags2::NONE,
        1,
        1,
    );
}

fn layers() -> vk::ImageSubresourceLayers {
    vk::ImageSubresourceLayers {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        mip_level: 0,
        base_array_layer: 0,
        layer_count: 1,
    }
}
