use super::{super::GameRenderer, MeshDispatch};
use crate::Error;
use ash::vk;

impl GameRenderer {
    pub(in crate::gpu::game) fn validate_mesh(
        &self,
        pipeline_id: u64,
        dispatch: MeshDispatch,
    ) -> Result<MeshDispatch, Error> {
        let pipeline = self
            .graphics
            .pipelines
            .get(&pipeline_id)
            .ok_or(Error::Missing)?;
        if !pipeline.mesh || self.logical.mesh.is_none() {
            return Err(Error::Unsupported);
        }
        let mut mesh = vk::PhysicalDeviceMeshShaderPropertiesEXT::default();
        let max_draw_count = {
            let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut mesh);
            unsafe {
                self.loaded
                    .instance()
                    .get_physical_device_properties2(self.adapter.physical, &mut properties)
            };
            properties.properties.limits.max_draw_indirect_count
        };
        let (limits, total) = if pipeline.task {
            (
                mesh.max_task_work_group_count,
                mesh.max_task_work_group_total_count,
            )
        } else {
            (
                mesh.max_mesh_work_group_count,
                mesh.max_mesh_work_group_total_count,
            )
        };
        let valid = |groups: [u32; 3]| -> Result<(), Error> {
            if groups.iter().zip(limits).any(|(&n, max)| n > max)
                || groups
                    .into_iter()
                    .try_fold(1u64, |p, n| p.checked_mul(u64::from(n)))
                    .is_none_or(|p| p > u64::from(total))
            {
                return Err(Error::Unsupported);
            }
            Ok(())
        };
        let indirect = match dispatch {
            MeshDispatch::Direct(groups) => {
                valid(groups)?;
                None
            }
            MeshDispatch::Indirect {
                buffer,
                offset,
                count,
                stride,
            } => Some((buffer, offset, count, stride)),
            MeshDispatch::IndirectCount {
                buffer,
                offset,
                count_buffer,
                count_offset,
                max_count,
                stride,
            } => {
                if !self.logical.draw_indirect_count {
                    return Err(Error::Unsupported);
                }
                let counter = self.buffers.get(&count_buffer).ok_or(Error::Missing)?;
                if count_offset % 4 != 0
                    || count_offset
                        .checked_add(4)
                        .is_none_or(|end| end > counter.size)
                {
                    return Err(Error::Memory);
                }
                Some((buffer, offset, max_count, stride))
            }
        };
        if let Some((buffer, offset, count, stride)) = indirect {
            let buffer = self.buffers.get(&buffer).ok_or(Error::Missing)?;
            let end = if count == 0 {
                offset
            } else {
                offset
                    .checked_add(u64::from(count - 1) * u64::from(stride))
                    .and_then(|n| n.checked_add(12))
                    .ok_or(Error::Memory)?
            };
            if offset % 4 != 0
                || stride % 4 != 0
                || (count > 1 && stride < 12)
                || end > buffer.size
                || count > max_draw_count
            {
                return Err(Error::Memory);
            }
            // Indirect counts and group dimensions are queue-ordered GPU
            // inputs. Reading them on the CPU would serialize their producers.
        }
        Ok(dispatch)
    }

    pub(super) fn record_mesh(
        &self,
        command: vk::CommandBuffer,
        dispatch: MeshDispatch,
    ) -> Result<(), Error> {
        let mesh = self.logical.mesh.as_ref().ok_or(Error::Unsupported)?;
        unsafe {
            match dispatch {
                MeshDispatch::Direct(groups) => {
                    mesh.cmd_draw_mesh_tasks(command, groups[0], groups[1], groups[2])
                }
                MeshDispatch::Indirect {
                    buffer,
                    offset,
                    count,
                    stride,
                } => mesh.cmd_draw_mesh_tasks_indirect(
                    command,
                    self.buffers.get(&buffer).ok_or(Error::Missing)?.buffer,
                    offset,
                    count,
                    stride,
                ),
                MeshDispatch::IndirectCount {
                    buffer,
                    offset,
                    count_buffer,
                    count_offset,
                    max_count,
                    stride,
                } => {
                    mesh.cmd_draw_mesh_tasks_indirect_count(
                        command,
                        self.buffers.get(&buffer).ok_or(Error::Missing)?.buffer,
                        offset,
                        self.buffers
                            .get(&count_buffer)
                            .ok_or(Error::Missing)?
                            .buffer,
                        count_offset,
                        max_count,
                        stride,
                    );
                }
            }
        }
        Ok(())
    }
}
