//! A returned generated slot retains its primary command structure at stable
//! argument/preprocess addresses. Current source owners stay on the invocation.
use super::{identity::Identity, profile::Profile};
use crate::{
    Error,
    context::Context,
    program::{
        storage,
        stream::{self, Prepared, Recorded, Stream},
        timestamps,
    },
};
use ash::vk;
use std::sync::Arc;

struct Command {
    device: native_vk::graphics::RetainedDevice,
    pool: vk::CommandPool,
    buffer: vk::CommandBuffer,
}

impl Command {
    fn new(ctx: &Context) -> Result<Self, Error> {
        let pool = unsafe {
            ctx.vk.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(ctx.family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )
        }?;
        let mut out = Self {
            device: ctx.renderer.clone(),
            pool,
            buffer: vk::CommandBuffer::null(),
        };
        out.buffer = unsafe {
            ctx.vk.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1),
            )
        }?[0];
        Ok(out)
    }

    fn reset(&self) -> Result<(), Error> {
        unsafe {
            self.device
                .device()
                .reset_command_buffer(self.buffer, vk::CommandBufferResetFlags::empty())
        }?;
        Ok(())
    }
}

impl Drop for Command {
    fn drop(&mut self) {
        unsafe { self.device.device().destroy_command_pool(self.pool, None) };
    }
}

struct Template {
    command: Command,
    identity: Identity,
    profile: Profile,
}

pub(in crate::program::regions) fn matches_slot(
    native: &dyn std::any::Any,
    first: &crate::execute::Launch,
    gate: Option<&crate::predicate::Gate>,
    buffers: &[crate::hazards::Use],
    images: &[crate::execute::ImageUse],
) -> bool {
    native.downcast_ref::<Template>().is_some_and(|template| {
        template
            .identity
            .matches_inputs(first, gate, buffers, images)
    })
}

pub(in crate::program) fn record<'a>(
    ctx: &Arc<Context>,
    streams: impl Iterator<Item = Stream<'a>> + Clone,
    timestamps: &timestamps::Batches,
    allow_generated: bool,
) -> Result<(Option<storage::Slot>, vk::CommandBuffer, Recorded), Error> {
    let mut prepared = Prepared::new(ctx, streams.clone(), allow_generated)?;
    // A whole physical region has no intermediate copy, report, reset, scene
    // action or timestamp. Those operations retain their original recording.
    // Recorded, reused, mixed operations, sample leases, semantic observations,
    // no region, unsupported identity, changed template effects.
    let mut native_work = [0; 8];
    let candidate = if prepared.regions.selected.is_empty() {
        native_work[5] = 1;
        false
    } else if prepared.one_time || !timestamps.is_empty() {
        native_work[4] = 1;
        false
    } else if prepared.regions.selected.len() != 1
        || !prepared
            .regions
            .selected
            .get(&0)
            .is_some_and(|region| region.len() == prepared.entries.len())
    {
        native_work[2] = 1;
        false
    } else if prepared.regions.selected[&0].launches[0].samples.is_some() {
        native_work[3] = 1;
        false
    } else {
        true
    };
    if candidate {
        let region = prepared.regions.selected.get_mut(&0).unwrap();
        let previous = Arc::get_mut(&mut region.run)
            .expect("new generated lease")
            .take_native::<Template>();
        if let Some(template) = previous.as_ref()
            && template.identity.matches(region)
        {
            let profile = template.profile.clone();
            let command = template.command.buffer;
            let bytes = template.identity.estimate();
            Arc::get_mut(&mut region.run)
                .unwrap()
                .set_native(previous.unwrap(), bytes);
            let recorded = profile.instantiate(&prepared, &prepared.regions.selected[&0]);
            return Ok((None, command, recorded));
        }
        if let Some(identity) = Identity::capture(region) {
            native_work[7] = u64::from(previous.is_some());
            let command = match previous {
                Some(template) => {
                    template.command.reset()?;
                    template.command
                }
                None => Command::new(ctx)?,
            };
            let cmd = command.buffer;
            let mut recorded =
                stream::record_prepared(ctx, streams, cmd, timestamps, None, None, prepared)?;
            native_work[0] = 1;
            recorded.native_work = native_work;
            let profile = Profile::capture(&recorded);
            let bytes = identity.estimate();
            Arc::get_mut(&mut recorded.generated[0])
                .expect("recorded generated lease")
                .set_native(
                    Box::new(Template {
                        command,
                        identity,
                        profile,
                    }),
                    bytes,
                );
            return Ok((None, cmd, recorded));
        }
        native_work[6] = 1;
    }
    let slot = ctx.program_storage()?;
    let cmd = slot.command();
    let result = slot
        .record(|cmd| stream::record_prepared(ctx, streams, cmd, timestamps, None, None, prepared));
    match result {
        Ok(mut recorded) => {
            recorded.native_work = native_work;
            Ok((Some(slot), cmd, recorded))
        }
        Err(error) => {
            ctx.retire_program_storage(slot);
            Err(error)
        }
    }
}
