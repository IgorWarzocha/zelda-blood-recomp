//! A physical host-point cohort shares allocation, not readiness or verdicts.
use super::{Bank, Buffer, Context, Error, Verdict, read_verdict, record_copy};
use ash::vk;
use std::{
    ptr::NonNull,
    sync::{Arc, OnceLock},
};

const MAX_POINTS: usize = 64;
const MAX_BYTES: u64 = 256 << 10;

/// One-shot storage owned by the actual points through physical retirement.
/// Sibling commands write disjoint slices, never another point's snapshot.
struct Cohort {
    bank: Arc<Bank>,
    readback: Arc<Buffer>,
    mapped: NonNull<u32>,
    pool: vk::CommandPool,
}

// Construction and command recording finish before queue admission. Each
// mapped interval is read only after its own device release and completion.
unsafe impl Send for Cohort {}
unsafe impl Sync for Cohort {}

impl Drop for Cohort {
    fn drop(&mut self) {
        unsafe { self.readback.ctx.vk.destroy_command_pool(self.pool, None) };
    }
}

struct Writing {
    cohort: Arc<Cohort>,
    commands: std::vec::IntoIter<vk::CommandBuffer>,
    offset: u64,
}

impl Writing {
    fn new(bank: &Arc<Bank>, count: usize, size: u64) -> Result<Self, Error> {
        let ctx = &bank.buffer.ctx;
        let bytes = size * count as u64;
        let readback = Buffer::readback(ctx, bytes)?;
        let mapped = readback.map_readback()?.cast::<u32>();
        // A missing copy must fail its ENABLED/MAGIC validation at every cut.
        unsafe {
            mapped
                .as_ptr()
                .write_bytes(0, bytes as usize / size_of::<u32>())
        };
        let pool = unsafe {
            ctx.vk.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(ctx.family),
                None,
            )
        }?;
        let cohort = Arc::new(Cohort {
            bank: bank.clone(),
            readback,
            mapped,
            pool,
        });
        let commands = unsafe {
            ctx.vk.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(count as u32),
            )
        }?;
        Ok(Self {
            cohort,
            commands: commands.into_iter(),
            offset: 0,
        })
    }
}

pub(crate) struct Prefixes<'a> {
    bank: &'a Arc<Bank>,
    lanes: usize,
    size: u64,
    remaining: usize,
    writing: Option<Writing>,
}

impl<'a> Prefixes<'a> {
    pub(crate) fn new(bank: &'a Arc<Bank>, points: usize) -> Result<Self, Error> {
        let (lanes, size) = bank.snapshot_shape()?;
        Ok(Self {
            bank,
            lanes,
            size,
            remaining: points,
            writing: None,
        })
    }

    fn capacity(&self) -> usize {
        MAX_POINTS.min((MAX_BYTES / self.size).max(1) as usize)
    }

    pub(crate) fn recorded_storage(&self, points: usize) -> (usize, u64, usize) {
        debug_assert_eq!(self.remaining, 0);
        (
            points.div_ceil(self.capacity()),
            points as u64 * self.size,
            self.lanes,
        )
    }

    pub(crate) fn record(
        &mut self,
        value: u64,
        finish: impl FnOnce(&Context, vk::CommandBuffer),
    ) -> Result<Prefix, Error> {
        if self.remaining == 0 {
            return Err(Error::Invalid("host point exceeded original cut count"));
        }
        if self
            .writing
            .as_ref()
            .is_none_or(|work| work.commands.len() == 0)
        {
            let count = self.remaining.min(self.capacity());
            self.writing = Some(Writing::new(self.bank, count, self.size)?);
        }
        let work = self.writing.as_mut().unwrap();
        let command = work.commands.next().unwrap();
        let offset = work.offset;
        work.offset += self.size;
        self.remaining -= 1;
        let cohort = &work.cohort;
        let ctx = &self.bank.buffer.ctx;
        unsafe {
            ctx.vk
                .begin_command_buffer(command, &vk::CommandBufferBeginInfo::default())?
        };
        record_copy(
            ctx,
            command,
            self.bank.buffer.handle,
            cohort.readback.handle,
            offset,
            self.size,
        );
        finish(ctx, command);
        unsafe { ctx.vk.end_command_buffer(command)? };
        Ok(Prefix {
            cohort: cohort.clone(),
            command,
            offset,
            lanes: self.lanes,
            value,
            verdict: OnceLock::new(),
        })
    }
}

pub(crate) struct Prefix {
    cohort: Arc<Cohort>,
    command: vk::CommandBuffer,
    offset: u64,
    lanes: usize,
    value: u64,
    verdict: OnceLock<Verdict>,
}

impl Prefix {
    pub(crate) fn command(&self) -> vk::CommandBuffer {
        self.command
    }

    /// The original point has acquired its exact coherent readback interval.
    pub(crate) fn verify(&self) -> Result<(), Error> {
        self.verdict
            .get_or_init(|| {
                let mapped = unsafe {
                    self.cohort
                        .mapped
                        .add(self.offset as usize / size_of::<u32>())
                };
                read_verdict(&self.cohort.bank, mapped, self.lanes, self.value)
            })
            .check()
    }
}
