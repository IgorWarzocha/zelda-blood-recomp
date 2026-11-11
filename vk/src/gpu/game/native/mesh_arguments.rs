//! Consume real NVN indirect records in queue order without a CPU count read.
use super::{GameRenderer, NativeBufferUse, NativePipelineOptions, NativeRoots, graphics};
use crate::Error;
use ash::vk;

impl GameRenderer {
    pub fn install_native_mesh_arguments(&mut self, id: u64) -> Result<(), Error> {
        let data = include_bytes!(concat!(env!("OUT_DIR"), "/native-mesh-arguments.comp.spv"));
        let words: Vec<_> = data
            .chunks_exact(4)
            .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
            .collect();
        self.install_native_compute(id, &words, &[], NativePipelineOptions::default())
    }

    /// Convert exactly one record immediately before its consumer. An earlier
    /// mesh launch may write the next record or its count, so callers must not
    /// preconvert an entire command array before those intervening launches.
    #[allow(clippy::too_many_arguments)]
    pub fn transcode_native_mesh_arguments(
        &mut self,
        program: u64,
        state_buffer: u64,
        source: graphics::IndirectBuffer,
        count: Option<graphics::IndirectBuffer>,
        record_index: u32,
        is_3d: bool,
        target: graphics::IndirectBuffer,
    ) -> Result<(), Error> {
        let source_bytes = if is_3d { 12 } else { 16 };
        self.validate_indirect_buffer(source, source_bytes)?;
        self.validate_indirect_buffer(target, 16)?;
        if let Some(count) = count {
            self.validate_indirect_buffer(count, 4)?;
        }
        let source_address =
            self.buffer_device_address(source.buffer, source.offset, source_bytes)?;
        let target_address = self.buffer_device_address(target.buffer, target.offset, 16)?;
        let count_address = count
            .map(|count| self.buffer_device_address(count.buffer, count.offset, 4))
            .transpose()?
            .unwrap_or(0);
        let mut data = Vec::with_capacity(32);
        for address in [source_address, count_address, target_address] {
            data.extend_from_slice(&address.to_le_bytes());
        }
        data.extend_from_slice(&record_index.to_le_bytes());
        data.extend_from_slice(
            &(u32::from(is_3d) | (u32::from(count.is_some()) << 1)).to_le_bytes(),
        );
        self.create_snapshot_buffer(state_buffer, &data)?;
        let state_address = self.buffer_device_address(state_buffer, 0, data.len() as u64)?;
        let mut roots: NativeRoots = [0; 8];
        roots[5] = state_address;
        let mut uses = vec![
            NativeBufferUse {
                buffer: source.buffer,
                offset: source.offset,
                size: source_bytes,
                write: false,
                stages: vk::ShaderStageFlags::COMPUTE,
            },
            NativeBufferUse {
                buffer: target.buffer,
                offset: target.offset,
                size: 16,
                write: true,
                stages: vk::ShaderStageFlags::COMPUTE,
            },
            NativeBufferUse {
                buffer: state_buffer,
                offset: 0,
                size: data.len() as u64,
                write: false,
                stages: vk::ShaderStageFlags::COMPUTE,
            },
        ];
        if let Some(count) = count {
            uses.push(NativeBufferUse {
                buffer: count.buffer,
                offset: count.offset,
                size: 4,
                write: false,
                stages: vk::ShaderStageFlags::COMPUTE,
            });
        }
        self.dispatch_native_resources(program, [1, 1, 1], None, &roots, &uses, &[], &[])
    }
}
