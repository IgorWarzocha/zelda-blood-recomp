//! Each accepted producer owns a distinct diagnostic copy until completion.
use super::*;
use std::ptr::NonNull;

pub(crate) enum Item {
    Predicate(Arc<Snapshot>),
    Arguments(Arc<crate::readback::Arguments>),
}

impl Item {
    fn span(&self) -> crate::allocation::Span {
        match self {
            Self::Predicate(s) => crate::allocation::Span {
                buffer: s.buffer.clone(),
                offset: 0,
                len: BYTES,
            },
            Self::Arguments(s) => s.span.clone(),
        }
    }
}

pub(crate) struct Readback {
    sources: Vec<(Item, usize)>,
    staging: Arc<Buffer>,
    mapped: NonNull<u32>,
    pool: vk::CommandPool,
    command: vk::CommandBuffer,
}
// The producer writes these independent bytes once. Fault Snapshot's OnceLock
// publishes them only after that exact producer physically completes.
unsafe impl Send for Readback {}
unsafe impl Sync for Readback {}

impl Readback {
    pub(crate) fn new(snapshots: Vec<Item>) -> Result<Option<Self>, Error> {
        if snapshots.is_empty() {
            return Ok(None);
        }
        let mut sources: Vec<(Item, usize)> = Vec::new();
        for snapshot in snapshots {
            if let Some((_, count)) = sources.iter_mut().find(|(s, _)| match (s, &snapshot) {
                (Item::Predicate(a), Item::Predicate(b)) => Arc::ptr_eq(a, b),
                (Item::Arguments(a), Item::Arguments(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }) {
                *count += 1;
            } else {
                sources.push((snapshot, 1));
            }
        }
        let ctx = sources[0].0.span().buffer.ctx.clone();
        let size = BYTES * sources.len() as u64;
        let staging = Buffer::readback(&ctx, size)?;
        let mapped = staging.map_readback()?.cast::<u32>();
        let pool = unsafe {
            ctx.vk.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(ctx.family),
                None,
            )
        }?;
        let create = || -> Result<_, Error> {
            let cmd = unsafe {
                ctx.vk.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
            }?[0];
            let read = Scope::new(P::COPY, A::TRANSFER_READ, false);
            let write = Scope::new(P::ALL_TRANSFER, A::TRANSFER_WRITE, true);
            let before: Vec<_> = sources
                .iter()
                .map(|(s, _)| barrier(s.span().buffer.handle, 0, BYTES, write, read))
                .collect();
            let mut after: Vec<_> = sources
                .iter()
                .map(|(s, _)| barrier(s.span().buffer.handle, 0, BYTES, read, write))
                .collect();
            after.push(barrier(
                staging.handle,
                0,
                size,
                write,
                Scope::new(P::HOST, A::HOST_READ, false),
            ));
            unsafe {
                ctx.vk
                    .begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())?;
                ctx.vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&before),
                );
                for (i, (source, _)) in sources.iter().enumerate() {
                    ctx.vk.cmd_copy_buffer(
                        cmd,
                        source.span().buffer.handle,
                        staging.handle,
                        &[vk::BufferCopy {
                            src_offset: 0,
                            dst_offset: i as u64 * BYTES,
                            size: BYTES,
                        }],
                    );
                }
                ctx.vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&after),
                );
                ctx.vk.end_command_buffer(cmd)?;
            }
            Ok(cmd)
        };
        match create() {
            Ok(command) => Ok(Some(Self {
                sources,
                staging,
                mapped,
                pool,
                command,
            })),
            Err(error) => {
                unsafe {
                    ctx.vk.destroy_command_pool(pool, None);
                }
                Err(error)
            }
        }
    }

    pub(crate) fn command(&self) -> vk::CommandBuffer {
        self.command
    }

    pub(crate) fn report(&self, producer: u64, clean: bool) {
        let rows = self.mapped.as_ptr().cast::<[u32; 6]>();
        for (i, (source, occurrences)) in self.sources.iter().enumerate() {
            let words = unsafe { rows.add(i).read_volatile() }.map(u32::from_le);
            match source {
                Item::Predicate(s) => s.report(producer, *occurrences, words),
                Item::Arguments(s) if clean => s.report(producer, *occurrences, words),
                Item::Arguments(_) => (),
            }
        }
    }
}

impl Drop for Readback {
    fn drop(&mut self) {
        unsafe {
            self.staging.ctx.vk.destroy_command_pool(self.pool, None);
        }
    }
}
