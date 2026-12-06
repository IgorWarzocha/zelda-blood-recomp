//! One tape leases a native pool exclusively. Eviction returns the reset pool,
//! never a recording that still names the old tape's operands.
use crate::{Error, context::Context};
use ash::vk;
use std::sync::{
    Mutex, Weak,
    atomic::{AtomicU64, Ordering::Relaxed},
};

const MAX_IDLE_PER_KIND: usize = 16;

#[derive(Default)]
pub(crate) struct Recycler {
    // 0 = primary, 1 = primary + preprocess, 2 = reusable secondary (draw island).
    bins: Mutex<[Vec<Native>; 3]>,
    created: AtomicU64,
    reused: AtomicU64,
    requests: AtomicU64,
}

pub(super) struct Command {
    native: Option<Native>,
    recycler: Weak<Recycler>,
}

struct Native {
    device: native_vk::graphics::RetainedDevice,
    pool: vk::CommandPool,
    body: vk::CommandBuffer,
    preprocess: Option<vk::CommandBuffer>,
    secondary: bool,
}

impl Command {
    pub fn new(ctx: &Context, preprocess: bool, secondary: bool) -> Result<Self, Error> {
        debug_assert!(!(secondary && preprocess));
        let kind = if secondary {
            2
        } else {
            usize::from(preprocess)
        };
        let recycler = &ctx.tape_commands;
        let cached = recycler.bins.lock().unwrap()[kind].pop();
        let native = if let Some(native) = cached {
            recycler.reused.fetch_add(1, Relaxed);
            native
        } else {
            let native = Native::new(ctx, preprocess, secondary)?;
            recycler.created.fetch_add(1, Relaxed);
            native
        };
        let requests = recycler.requests.fetch_add(1, Relaxed) + 1;
        if requests == 1 || requests.is_multiple_of(256) {
            platform::frame_trace::event(
                "nvn_tape_command_pool",
                format_args!(
                    "requests={requests} created={} reused={}",
                    recycler.created.load(Relaxed),
                    recycler.reused.load(Relaxed),
                ),
            );
        }
        Ok(Self {
            native: Some(native),
            recycler: std::sync::Arc::downgrade(recycler),
        })
    }

    pub fn buffer(&self) -> vk::CommandBuffer {
        self.native.as_ref().unwrap().body
    }

    pub fn preprocess(&self) -> Option<vk::CommandBuffer> {
        self.native.as_ref().unwrap().preprocess
    }

    pub fn is_secondary(&self) -> bool {
        self.native.as_ref().unwrap().secondary
    }
}

impl Drop for Command {
    fn drop(&mut self) {
        let native = self.native.take().unwrap();
        let Some(recycler) = self.recycler.upgrade() else {
            return;
        };
        let kind = if native.secondary {
            2
        } else {
            usize::from(native.preprocess.is_some())
        };
        if recycler.bins.lock().unwrap()[kind].len() >= MAX_IDLE_PER_KIND {
            return;
        }
        // No other tape can record from the pool here. The template owns it
        // until physical retirement, or was never submitted.
        if unsafe {
            native
                .device
                .device()
                .reset_command_pool(native.pool, vk::CommandPoolResetFlags::RELEASE_RESOURCES)
        }
        .is_err()
        {
            return;
        }
        let mut bins = recycler.bins.lock().unwrap();
        if bins[kind].len() < MAX_IDLE_PER_KIND {
            bins[kind].push(native);
        }
    }
}

impl Native {
    fn new(ctx: &Context, preprocess: bool, secondary: bool) -> Result<Self, Error> {
        let pool = unsafe {
            ctx.vk.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(ctx.family),
                None,
            )
        }?;
        let mut out = Self {
            device: ctx.renderer.clone(),
            pool,
            body: vk::CommandBuffer::null(),
            preprocess: None,
            secondary,
        };
        let level = if secondary {
            vk::CommandBufferLevel::SECONDARY
        } else {
            vk::CommandBufferLevel::PRIMARY
        };
        let buffers = unsafe {
            ctx.vk.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .level(level)
                    .command_buffer_count(1 + u32::from(preprocess)),
            )
        }?;
        out.body = buffers[0];
        out.preprocess = buffers.get(1).copied();
        Ok(out)
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        unsafe { self.device.device().destroy_command_pool(self.pool, None) };
    }
}
