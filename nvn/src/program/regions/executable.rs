//! Retain the actual generated draw primary independently of current semantic
//! observations and input-admission commands. Only physically retired slots
//! can expose their cached native body to another invocation.
use super::{Region, identity::Identity};
use crate::{
    Error,
    context::Context,
    execute::Launch,
    predicate::Gate,
    samples::query::{Query, RetainedQuery},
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
    query: Option<RetainedQuery>,
    bytes: u64,
}

impl Template {
    fn matches(&self, first: &Launch, gate: Option<&Gate>) -> bool {
        self.identity.matches_inputs(first, gate)
            && match (&self.query, &first.samples) {
                (None, None) => true,
                (Some(query), Some(owner)) => query.matches(owner),
                _ => false,
            }
    }

    fn bind_query(&self, first: &Launch) -> Result<Option<Query>, Error> {
        self.query
            .as_ref()
            .map(|query| {
                first
                    .samples
                    .as_ref()
                    .and_then(|owner| query.bind(owner))
                    .ok_or(Error::Invalid("retained query lost semantic owner"))
            })
            .transpose()
    }
}

pub(in crate::program) struct Body {
    pub command: vk::CommandBuffer,
    pub query: Option<Query>,
    pub reused: bool,
    pub replaced: bool,
}

pub(in crate::program::regions) fn matches_slot(
    native: &dyn std::any::Any,
    first: &Launch,
    gate: Option<&Gate>,
) -> bool {
    native
        .downcast_ref::<Template>()
        .is_some_and(|template| template.matches(first, gate))
}

pub(super) fn record(ctx: &Context, region: &mut Region<'_>) -> Result<Body, Error> {
    let first = region.launches[0];
    let previous = Arc::get_mut(&mut region.run)
        .expect("new generated lease")
        .take_native::<Template>();
    if let Some(template) = previous.as_ref()
        && template.matches(first, region.gate)
    {
        let query = template.bind_query(first)?;
        let command = template.command.buffer;
        let bytes = template.bytes;
        Arc::get_mut(&mut region.run)
            .unwrap()
            .set_native(previous.unwrap(), bytes);
        return Ok(Body {
            command,
            query,
            reused: true,
            replaced: false,
        });
    }
    let replaced = previous.is_some();
    let identity = Identity::capture(region).ok_or(Error::Invalid(
        "generated fixed-state qualification changed",
    ))?;
    let command = match previous {
        Some(template) => {
            template.command.reset()?;
            template.command
        }
        None => Command::new(ctx)?,
    };
    let query = first.samples.as_ref().map(Query::new).transpose()?;
    let cmd = command.buffer;
    unsafe {
        ctx.vk.begin_command_buffer(
            cmd,
            // DGC forbids SIMULTANEOUS_USE. Its physical slot is exclusively
            // leased until the complete programme receipt has retired.
            &vk::CommandBufferBeginInfo::default(),
        )?;
    }
    if let Some(query) = &query {
        query.reset(cmd);
    }
    if let Some(rate) = first.draw().and_then(|draw| draw.rate.as_ref()) {
        rate.convert(cmd);
    }
    first.begin_generated(cmd, false, false)?;
    if let Some(query) = &query {
        query.begin(cmd);
    }
    let execute = || region.run.record(cmd, None);
    if region.gate.is_some() {
        region.run.conditional(cmd, execute);
    } else {
        execute();
    }
    if let Some(query) = &query {
        query.end(cmd);
    }
    unsafe {
        ctx.vk.cmd_end_rendering(cmd);
        ctx.vk.end_command_buffer(cmd)?;
    }
    let retained = query.as_ref().map(Query::retain);
    let bytes = 16384 + identity.retained_bytes();
    Arc::get_mut(&mut region.run).unwrap().set_native(
        Box::new(Template {
            command,
            identity,
            query: retained,
            bytes,
        }),
        bytes,
    );
    Ok(Body {
        command: cmd,
        query,
        reused: false,
        replaced,
    })
}
