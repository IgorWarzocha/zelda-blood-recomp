use super::{BufferBinding, GameRenderer, graphics::ImageBinding};
use crate::Error;
use ash::vk;

impl GameRenderer {
    pub fn dispatch(
        &mut self,
        program_id: u64,
        groups: [u32; 3],
        bindings: &[BufferBinding],
    ) -> Result<(), Error> {
        self.dispatch_resources(program_id, groups, bindings, &[])
    }

    pub fn dispatch_resources(
        &mut self,
        program_id: u64,
        groups: [u32; 3],
        buffers: &[BufferBinding],
        images: &[ImageBinding],
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let program = self.programs.get(&program_id).ok_or(Error::Missing)?;
        let properties = unsafe {
            self.loaded
                .instance()
                .get_physical_device_properties(self.adapter.physical)
        };
        if groups
            .iter()
            .zip(properties.limits.max_compute_work_group_count)
            .any(|(&n, max)| n > max)
        {
            return Err(Error::Unsupported);
        }
        let declarations = program.bindings.clone();
        let (pool, set) =
            self.resource_descriptors(program.set_layout, &declarations, buffers, images)?;
        let result = self.record_dispatch(program_id, groups, set);
        self.defer_release(move |device| unsafe { device.destroy_descriptor_pool(pool, None) });
        result?;
        self.note_buffer_ranges(
            buffers
                .iter()
                .map(|binding| (binding.buffer, binding.offset, binding.size)),
        )?;
        self.compute_written_images(images, &declarations)
    }

    fn record_dispatch(
        &mut self,
        id: u64,
        groups: [u32; 3],
        set: vk::DescriptorSet,
    ) -> Result<(), Error> {
        let program = self.programs.get(&id).ok_or(Error::Missing)?;
        let (pipeline, layout) = (program.pipeline, program.layout);
        let device = self.logical.device.clone();
        let command = self.begin_graphics()?;
        self.counter_prepare(command)?;
        super::graphics::command::memory_barrier(&device, command);
        self.counter_begin(command, false, false)?;
        let profile = self.profile_prepare(command, || {
            format!(
                "kind=dispatch program={id:#x} pipeline={pipeline:?} groups={},{},{}",
                groups[0], groups[1], groups[2]
            )
        })?;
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
            self.profile_start(command, &profile);
            device.cmd_dispatch(command, groups[0], groups[1], groups[2]);
            self.profile_end(command, profile);
        }
        self.counter_end(command, false, false)?;
        super::graphics::command::memory_barrier(&device, command);
        self.finish_graphics()?;
        self.retain_counter_segment()
    }
}
