//! Bounded completed-launch metadata; this is not an input-authority path.
use super::{Action, Launch};
use ash::vk;

impl Launch {
    pub(crate) fn diagnostic(&self) -> String {
        use std::fmt::Write as _;
        let mut label = format!("pipeline={:x}", self.pipeline.identity());
        if let Some(fingerprint) = self.pipeline.0.compute_fingerprint {
            label.push_str(" artifact=");
            for byte in fingerprint {
                let _ = write!(label, "{byte:02x}");
            }
        }
        self.pipeline.append_shader_identities(&mut label);
        match &self.action {
            Action::Dispatch([x, y, z]) => {
                let _ = write!(label, " groups={x}x{y}x{z}");
            }
            Action::Indirect(_) => label.push_str(" groups=indirect"),
            Action::Draw(draw) => {
                let area = draw.area;
                let scissor = draw.scissor;
                let _ = write!(
                    label,
                    " draw_area={}x{} draw_offset={},{} scissor={}x{} vertex_bindings={}",
                    area.extent.width,
                    area.extent.height,
                    area.offset.x,
                    area.offset.y,
                    scissor.extent.width,
                    scissor.extent.height,
                    draw.vertices.len()
                );
                match &draw.args {
                    crate::DrawArgs::Direct(vk::DrawIndirectCommand {
                        vertex_count: count,
                        instance_count: instances,
                        first_vertex: first,
                        first_instance,
                    }) => {
                        let _ = write!(
                            label,
                            " draw=direct count={count} instances={instances} first={first} first_instance={first_instance}"
                        );
                    }
                    crate::DrawArgs::Indexed(vk::DrawIndexedIndirectCommand {
                        index_count: count,
                        instance_count: instances,
                        first_index: first,
                        vertex_offset,
                        first_instance,
                    }) => {
                        let _ = write!(
                            label,
                            " draw=indexed count={count} instances={instances} first={first} vertex_offset={vertex_offset} first_instance={first_instance}"
                        );
                    }
                    crate::DrawArgs::Indirect {
                        source,
                        indexed,
                        count,
                        stride,
                    } => {
                        let _ = write!(
                            label,
                            " draw=indirect indexed={indexed} indirect_count={count} indirect_stride={stride} indirect_address={:x}",
                            source.address()
                        );
                    }
                    crate::DrawArgs::Mesh { groups: [x, y, z] } => {
                        let _ = write!(label, " draw=mesh groups={x}x{y}x{z}");
                    }
                    crate::DrawArgs::MeshIndirect { source } => {
                        let _ = write!(
                            label,
                            " draw=mesh_indirect indirect_address={:x}",
                            source.address()
                        );
                    }
                }
            }
        }
        let mut count = [0, 0];
        let mut shared = [0u64; 2];
        for use_ in self.resources.images().iter() {
            let surface = &use_.surface;
            let write = use_.guest_write;
            let attachment = vk::AccessFlags2::COLOR_ATTACHMENT_READ
                | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE
                | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ
                | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE;
            let shader = vk::AccessFlags2::SHADER_SAMPLED_READ
                | vk::AccessFlags2::SHADER_STORAGE_READ
                | vk::AccessFlags2::SHADER_STORAGE_WRITE;
            if use_.access.intersects(attachment) && use_.access.intersects(shader) {
                shared[0] += 1;
                shared[1] += u64::from(!write);
                if shared[0] <= 4 {
                    let _ = write!(
                        label,
                        " image_shared_ref={:x}:stages{:x}:access{:x}:guest_write{}",
                        surface.identity(),
                        use_.stages.as_raw(),
                        use_.access.as_raw(),
                        write
                    );
                }
            }
            let i = usize::from(write);
            count[i] += 1;
            if count[i] <= 6 {
                let image = &surface.0;
                let [w, h, d] = image.info.extent;
                let access = if write { "image_write" } else { "image_read" };
                let _ = write!(
                    label,
                    " {access}={:x}:{w}x{h}x{d}:{:?}:samples{}",
                    surface.identity(),
                    image.format,
                    image.info.samples
                );
            }
        }
        let _ = write!(
            label,
            " image_reads={} image_writes={} image_shared={} image_shared_readonly={}",
            count[0], count[1], shared[0], shared[1]
        );
        let [colors, depth, stencil] = self.attachment_stores().none_counts();
        let _ = write!(
            label,
            " color_store_none={colors} depth_store_none={depth} stencil_store_none={stencil}",
        );
        label
    }
}
