//! Draw a triangle into a color attachment.

use ash::vk;

pub(super) fn triangle(
    device: &ash::Device,
    command: vk::CommandBuffer,
    pipeline: vk::Pipeline,
    view: vk::ImageView,
    extent: vk::Extent2D,
    vertices: u32,
    clear: [f32; 4],
) {
    let color = vk::ClearValue {
        color: vk::ClearColorValue { float32: clear },
    };
    let attachment = vk::RenderingAttachmentInfo::default()
        .image_view(view)
        .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .load_op(vk::AttachmentLoadOp::CLEAR)
        .store_op(vk::AttachmentStoreOp::STORE)
        .clear_value(color);
    let rendering = vk::RenderingInfo::default()
        .render_area(vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent,
        })
        .layer_count(1)
        .color_attachments(std::slice::from_ref(&attachment));
    unsafe { device.cmd_begin_rendering(command, &rendering) };
    if vertices > 0 {
        let viewport = vk::Viewport {
            x: 0.0,
            y: 0.0,
            width: extent.width as f32,
            height: extent.height as f32,
            min_depth: 0.0,
            max_depth: 1.0,
        };
        let scissor = vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent,
        };
        unsafe {
            device.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, pipeline);
            device.cmd_set_viewport(command, 0, std::slice::from_ref(&viewport));
            device.cmd_set_scissor(command, 0, std::slice::from_ref(&scissor));
            device.cmd_draw(command, vertices, 1, 0, 0);
        }
    }
    unsafe { device.cmd_end_rendering(command) };
}
