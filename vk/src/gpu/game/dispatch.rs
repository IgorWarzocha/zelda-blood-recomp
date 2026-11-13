use super::{
    BufferBinding, GameRenderer,
    graphics::{ImageBinding, IndirectBuffer},
};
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
        self.dispatch_arguments(program_id, groups, None, buffers, images)
    }

    pub fn dispatch_indirect_resources(
        &mut self,
        program_id: u64,
        args: IndirectBuffer,
        buffers: &[BufferBinding],
        images: &[ImageBinding],
    ) -> Result<(), Error> {
        self.validate_indirect_buffer(args, 12)?;
        self.dispatch_arguments(program_id, [0; 3], Some(args), buffers, images)
    }

    pub(super) fn validate_indirect_buffer(
        &self,
        args: IndirectBuffer,
        size: u64,
    ) -> Result<(), Error> {
        let buffer = self.buffers.get(&args.buffer).ok_or(Error::Missing)?;
        if args.offset % 4 != 0
            || !args
                .offset
                .checked_add(size)
                .is_some_and(|end| end <= buffer.size)
        {
            return Err(Error::Memory);
        }
        Ok(())
    }

    fn dispatch_arguments(
        &mut self,
        program_id: u64,
        groups: [u32; 3],
        indirect: Option<IndirectBuffer>,
        buffers: &[BufferBinding],
        images: &[ImageBinding],
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let program = self.programs.get(&program_id).ok_or(Error::Missing)?;
        if program.native.is_some() {
            return Err(Error::Phase);
        }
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
        let accesses = self.descriptor_accesses(&declarations, buffers, images);
        let result = self.record_dispatch(program_id, groups, indirect, set, accesses);
        self.defer_release(move |device| unsafe { device.destroy_descriptor_pool(pool, None) });
        result?;
        self.note_texel_bindings(images, &declarations)?;
        self.note_buffer_ranges(
            buffers
                .iter()
                .map(|binding| (binding.buffer, binding.offset, binding.size)),
        )?;
        if let Some(args) = indirect {
            self.note_buffer_ranges([(args.buffer, args.offset, 12)])?;
        }
        self.compute_written_images(images, &declarations)
    }

    fn record_dispatch(
        &mut self,
        id: u64,
        groups: [u32; 3],
        indirect: Option<IndirectBuffer>,
        set: vk::DescriptorSet,
        mut accesses: Vec<super::dependencies::Access>,
    ) -> Result<(), Error> {
        let program = self.programs.get(&id).ok_or(Error::Missing)?;
        let (pipeline, layout) = (program.pipeline, program.layout);
        let device = self.logical.device.clone();
        let command = self.begin_graphics()?;
        self.counter_prepare(command)?;
        if let Some(args) = indirect {
            accesses.push(self.buffer_range_access(
                args.buffer,
                args.offset,
                12,
                vk::PipelineStageFlags2::DRAW_INDIRECT,
                false,
            ));
        }
        self.order_accesses(command, accesses);
        self.counter_begin(command, false, false)?;
        let profile = self.profile_prepare(command, || {
            format!(
                "kind=dispatch program={id:#x} pipeline={pipeline:?} indirect={indirect:?} groups={},{},{}",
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
            if let Some(args) = indirect {
                device.cmd_dispatch_indirect(
                    command,
                    self.buffers[&args.buffer].buffer,
                    args.offset,
                );
            } else {
                device.cmd_dispatch(command, groups[0], groups[1], groups[2]);
            }
            self.profile_end(command, profile);
        }
        self.counter_end(command, false, false)?;
        self.finish_graphics()?;
        self.retain_counter_segment()
    }
}
