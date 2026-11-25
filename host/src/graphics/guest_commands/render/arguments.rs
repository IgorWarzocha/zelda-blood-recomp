use super::*;

pub(super) fn physical_args(
    device: &Device,
    command: Command,
    mesh_words: &mut Option<nvn::PhysicalSlice>,
) -> Result<(DrawArgs, Option<(nvn::PhysicalSlice, vk::IndexType)>), BootFault> {
    Ok(match command {
        Command::Direct {
            count,
            instances,
            first,
            first_instance,
        } => (
            DrawArgs::Direct(vk::DrawIndirectCommand {
                vertex_count: count,
                instance_count: instances,
                first_vertex: first,
                first_instance,
            }),
            None,
        ),
        Command::Indexed {
            index,
            count,
            instances,
            first_instance,
            vertex_offset,
        } => {
            let indices = device
                .binding(index.address, index.bytes * u64::from(count))
                .map_err(fault)?;
            (
                DrawArgs::Indexed(vk::DrawIndexedIndirectCommand {
                    index_count: count,
                    instance_count: instances,
                    first_index: 0,
                    vertex_offset,
                    first_instance,
                }),
                Some((indices, index.format)),
            )
        }
        Command::Indirect { arguments, index } => {
            let size = if index.is_some() { 20 } else { 16 };
            let source = device.binding(arguments, size).map_err(fault)?;
            let index = index
                .map(|index| {
                    device
                        .binding_tail(index.address)
                        .map(|span| (span, index.format))
                })
                .transpose()
                .map_err(fault)?;
            (
                DrawArgs::Indirect {
                    source,
                    indexed: index.is_some(),
                    count: 1,
                    stride: size as u32,
                },
                index,
            )
        }
        Command::Mesh { groups, .. } => (DrawArgs::Mesh { groups }, None),
        Command::MeshIndirect {
            arguments,
            one_dimensional: false,
        } => (
            DrawArgs::MeshIndirect {
                source: device.binding(arguments, 12).map_err(fault)?,
            },
            None,
        ),
        Command::MeshIndirect {
            arguments,
            one_dimensional: true,
        } => {
            *mesh_words = Some(device.binding(arguments, 8).map_err(fault)?);
            // The NVN 1D ABI is {count, first}. Vulkan instead reads
            // {x, y, z}; first is delivered through the stage inputs below.
            let dims = device
                .draw_operand_data(&[0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0])
                .map_err(fault)?;
            (DrawArgs::MeshIndirect { source: dims }, None)
        }
    })
}

pub(super) fn patch_indirect(
    record: &mut nvn::Recorder<'_>,
    args: &DrawArgs,
    stages: &pipelines::StageSet<Arc<StagePacket>>,
    mesh_words: Option<&nvn::PhysicalSlice>,
) -> Result<(), nvn::Error> {
    let (source, len) = match args {
        DrawArgs::Indirect {
            source, indexed, ..
        } => (source.slice(if *indexed { 16 } else { 12 }, 4)?, 4),
        DrawArgs::MeshIndirect { source } => {
            if let Some(words) = mesh_words {
                record.patch_draw_operand(words, source, 4)?;
                let first = words.slice(4, 4)?;
                for stage in stages.iter().flatten() {
                    if let Some(root) = &stage.indirect_first_group {
                        record.patch_draw_operand(&first, root, 4)?;
                    }
                }
                if let Some(bank) = stages[2]
                    .as_ref()
                    .or(stages[3].as_ref())
                    .filter(|initial| initial.driver_copy_words & 8 != 0)
                    .and_then(|initial| initial.indirect_driver.as_ref())
                {
                    record.patch_draw_operand(&first, &bank.slice(16, 4)?, 4)?;
                }
            }
            (source.clone(), 12)
        }
        _ => return Ok(()),
    };
    for stage in stages.iter().flatten() {
        if let Some(input) = &stage.indirect_driver {
            if len == 12 {
                // In the mesh ABI only three dimension words are adjacent.
                // The optional first group at +16 was handled separately.
                let words = stage.driver_copy_words & 7;
                if words != 0 {
                    let first = u64::from(words.trailing_zeros());
                    let last = u64::from(u8::BITS - words.leading_zeros());
                    let bytes = (last - first) * 4;
                    record.patch_draw_operand(
                        &source.slice(first * 4, bytes)?,
                        &input.slice(first * 4, bytes)?,
                        bytes,
                    )?;
                }
            } else {
                record.patch_draw_operand(&source, input, len)?;
            }
        }
    }
    Ok(())
}
