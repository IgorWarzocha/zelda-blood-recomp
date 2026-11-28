//! Each accepted producer owns a distinct diagnostic copy until completion.
use super::*;
use std::ptr::NonNull;

pub(crate) enum Item {
    Predicate(Arc<Snapshot>),
    Arguments(Arc<crate::readback::Arguments>),
    Dispatch(Arc<crate::readback::DispatchSnapshot>),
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
            Self::Dispatch(s) => s.span.clone(),
        }
    }
}

pub(crate) struct Readback {
    sources: Vec<(Item, usize, u64)>,
    staging: Arc<Buffer>,
    mapped: NonNull<u8>,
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
        let mut sources: Vec<(Item, usize, u64)> = Vec::new();
        let mut size = 0;
        for snapshot in snapshots {
            if let Some((_, count, _)) = sources.iter_mut().find(|(s, _, _)| match (s, &snapshot) {
                (Item::Predicate(a), Item::Predicate(b)) => Arc::ptr_eq(a, b),
                (Item::Arguments(a), Item::Arguments(b)) => Arc::ptr_eq(a, b),
                (Item::Dispatch(a), Item::Dispatch(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }) {
                *count += 1;
            } else {
                let bytes = snapshot.span().len;
                sources.push((snapshot, 1, size));
                size += bytes;
            }
        }
        let ctx = sources[0].0.span().buffer.ctx.clone();
        let staging = Buffer::readback(&ctx, size)?;
        let mapped = staging.map_readback()?;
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
                .map(|(s, _, _)| {
                    let s = s.span();
                    barrier(s.buffer.handle, s.offset, s.len, write, read)
                })
                .collect();
            let mut after: Vec<_> = sources
                .iter()
                .map(|(s, _, _)| {
                    let s = s.span();
                    barrier(s.buffer.handle, s.offset, s.len, read, write)
                })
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
                for (source, _, offset) in &sources {
                    let source = source.span();
                    ctx.vk.cmd_copy_buffer(
                        cmd,
                        source.buffer.handle,
                        staging.handle,
                        &[vk::BufferCopy {
                            src_offset: source.offset,
                            dst_offset: *offset,
                            size: source.len,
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
        for (source, occurrences, offset) in &self.sources {
            let at = unsafe { self.mapped.as_ptr().add(*offset as usize) };
            if let Item::Dispatch(snapshot) = source {
                let bytes = unsafe { std::slice::from_raw_parts(at, snapshot.span.len as usize) };
                snapshot.report(producer, *occurrences, clean, bytes);
                continue;
            }
            let words = unsafe { at.cast::<[u32; 6]>().read_volatile() }.map(u32::from_le);
            match source {
                Item::Predicate(s) => s.report(producer, *occurrences, words),
                Item::Arguments(s) if clean => s.report(producer, *occurrences, words),
                Item::Arguments(_) => (),
                Item::Dispatch(_) => unreachable!(),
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
