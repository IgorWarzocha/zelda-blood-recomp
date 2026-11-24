//! Per-producer snapshots of the device's sticky, shader-written fault bank.
mod bank;
use crate::{Error, allocation::Buffer, context::Context};
use ash::vk;
pub(crate) use bank::Bank;
use std::{
    collections::VecDeque,
    ptr::NonNull,
    sync::{Arc, OnceLock},
};

const WORDS: usize = 8;
const BYTES: u64 = (WORDS * size_of::<u32>()) as u64;
const ENABLED: u32 = 1;
const MAGIC: u32 = 0x4e56_4e31;

/// A permanently mapped, independent GPU destination and its pre-recorded copy.
struct Slot {
    bank: Arc<Bank>,
    staging: Arc<Buffer>,
    mapped: NonNull<u32>,
    pool: vk::CommandPool,
    command: vk::CommandBuffer,
}

// Only the device mutates a slot, before submission or after retirement.
// Its observer reads only after the exact host release or physical completion,
// under OnceLock.
unsafe impl Send for Slot {}
unsafe impl Sync for Slot {}

impl Slot {
    fn new(bank: &Arc<Bank>, size: u64) -> Result<Self, Error> {
        Self::recorded(bank, size, |_, _| Ok(()))
    }

    fn recorded(
        bank: &Arc<Bank>,
        size: u64,
        finish: impl FnOnce(&Context, vk::CommandBuffer) -> Result<(), Error>,
    ) -> Result<Self, Error> {
        let source = &bank.buffer;
        let ctx = &source.ctx;
        let staging = Buffer::readback(ctx, size)?;
        let pool = unsafe {
            ctx.vk.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(ctx.family),
                None,
            )
        }?;
        let create = || -> Result<_, Error> {
            let command = unsafe {
                ctx.vk.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
            }?[0];
            unsafe {
                ctx.vk
                    .begin_command_buffer(command, &vk::CommandBufferBeginInfo::default())?;
            }
            record_copy(ctx, command, source.handle, staging.handle, size)?;
            finish(ctx, command)?;
            unsafe { ctx.vk.end_command_buffer(command)? };
            let mapped = staging.map_readback()?.cast::<u32>();
            unsafe {
                mapped
                    .as_ptr()
                    .write_bytes(0, size as usize / size_of::<u32>())
            };
            Ok((command, mapped))
        };
        match create() {
            Ok((command, mapped)) => Ok(Self {
                bank: bank.clone(),
                staging,
                mapped,
                pool,
                command,
            }),
            Err(error) => {
                unsafe { ctx.vk.destroy_command_pool(pool, None) };
                Err(error)
            }
        }
    }

    fn arm(&self) {
        // Retirement finished reading this slot. A missing copy must never
        // validate against the success bytes from a previous incarnation.
        unsafe { self.mapped.as_ptr().write_volatile(0) };
    }

    fn read(&self, lanes: usize, producer: u64) -> Verdict {
        let bytes = self.mapped.as_ptr().cast::<[u32; WORDS]>();
        let mut result = Verdict::Clean;
        for i in 0..lanes {
            let words = unsafe { bytes.add(i).read_volatile() }.map(u32::from_le);
            if words[0] != ENABLED || words[7] != MAGIC {
                return Verdict::Lost;
            }
            if words[1] != 0 || words[2..7] != [0; 5] {
                let source = if i == 0 {
                    None
                } else {
                    let Some(key) = self.bank.key(i) else {
                        return Verdict::Lost;
                    };
                    use std::fmt::Write;
                    let mut hex = String::with_capacity(64);
                    for byte in key {
                        write!(hex, "{byte:02x}").expect("string write");
                    }
                    eprintln!(
                        "nvn: original shader fault key={hex} producer={producer} lane={i} words={words:x?}"
                    );
                    Some(key)
                };
                result = Verdict::Fault { words, source };
            }
        }
        result
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        unsafe {
            let vk = &self.staging.ctx.vk;
            vk.destroy_command_pool(self.pool, None);
        }
    }
}

fn record_copy(
    ctx: &Context,
    command: vk::CommandBuffer,
    bank: vk::Buffer,
    staging: vk::Buffer,
    size: u64,
) -> Result<(), Error> {
    let shaders = vk::PipelineStageFlags2::ALL_GRAPHICS | vk::PipelineStageFlags2::COMPUTE_SHADER;
    let fault_write = vk::AccessFlags2::SHADER_STORAGE_WRITE;
    let copy = vk::PipelineStageFlags2::COPY;
    let transfer_read = vk::AccessFlags2::TRANSFER_READ;
    let scope = |buffer| {
        vk::BufferMemoryBarrier2::default()
            .buffer(buffer)
            .offset(0)
            .size(size)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
    };
    let before = [scope(bank)
        .src_stage_mask(shaders)
        .src_access_mask(fault_write)
        .dst_stage_mask(copy)
        .dst_access_mask(transfer_read)];
    let after = [
        // Later shaders must not increment the sticky bank while this copy
        // still reads it. They consume the same bank; only snapshots differ.
        scope(bank)
            .src_stage_mask(shaders | copy)
            .src_access_mask(fault_write | transfer_read)
            .dst_stage_mask(shaders)
            .dst_access_mask(fault_write | vk::AccessFlags2::SHADER_STORAGE_READ),
        scope(staging)
            .src_stage_mask(copy)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::HOST)
            .dst_access_mask(vk::AccessFlags2::HOST_READ),
    ];
    unsafe {
        ctx.vk.cmd_pipeline_barrier2(
            command,
            &vk::DependencyInfo::default().buffer_memory_barriers(&before),
        );
        ctx.vk.cmd_copy_buffer(
            command,
            bank,
            staging,
            &[vk::BufferCopy {
                src_offset: 0,
                dst_offset: 0,
                size,
            }],
        );
        ctx.vk.cmd_pipeline_barrier2(
            command,
            &vk::DependencyInfo::default().buffer_memory_barriers(&after),
        );
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Verdict {
    Clean,
    Fault {
        words: [u32; WORDS],
        source: Option<[u8; 32]>,
    },
    Lost,
}

impl Verdict {
    fn check(self) -> Result<(), Error> {
        match self {
            Self::Clean => Ok(()),
            Self::Fault {
                words,
                source: None,
            } => Err(Error::ShaderFault(words)),
            Self::Fault {
                words,
                source: Some(source),
            } => Err(Error::AttributedShaderFault { source, words }),
            Self::Lost => Err(vk::Result::ERROR_DEVICE_LOST.into()),
        }
    }
}

pub(crate) struct Snapshot {
    pub value: u64,
    slot: Arc<Slot>,
    lanes: usize,
    verdict: OnceLock<Verdict>,
    diagnostic: Option<Arc<crate::predicate::diagnostic::Readback>>,
}

impl Snapshot {
    /// A private copy for an interior host observation. It never enters the
    /// tail snapshot pool, so later copies, bank writes and slot reuse cannot
    /// alter this verdict. The submitting owner retains it to physical retirement.
    pub(crate) fn prefix(
        bank: &Arc<Bank>,
        value: u64,
        finish: impl FnOnce(&Context, vk::CommandBuffer) -> Result<(), Error>,
    ) -> Result<Arc<Self>, Error> {
        let (lanes, size) = bank.snapshot_shape()?;
        let slot = Arc::new(Slot::recorded(bank, size, finish)?);
        slot.arm();
        Ok(Arc::new(Self {
            value,
            slot,
            lanes,
            verdict: OnceLock::new(),
            diagnostic: None,
        }))
    }

    pub(crate) fn command(&self) -> vk::CommandBuffer {
        self.slot.command
    }

    fn published(&self) -> Verdict {
        *self.verdict.get_or_init(|| {
            let verdict = self.slot.read(self.lanes, self.value);
            if let Some(diagnostic) = &self.diagnostic {
                diagnostic.report(self.value, matches!(verdict, Verdict::Clean));
            }
            verdict
        })
    }

    /// Called only after this copy's exact host release or physical completion.
    pub fn verify(&self) -> Result<(), Error> {
        self.published().check()
    }
}

pub(crate) struct Prepared {
    slot: Arc<Slot>,
    lanes: usize,
    diagnostic: Option<Arc<crate::predicate::diagnostic::Readback>>,
}

impl Prepared {
    pub fn diagnostic_command(&self) -> Option<vk::CommandBuffer> {
        self.diagnostic.as_ref().map(|d| d.command())
    }

    pub fn command(&self) -> vk::CommandBuffer {
        self.slot.command
    }
}

#[derive(Default)]
pub(crate) struct Faults {
    free: Vec<Arc<Slot>>,
    size_class: u64,
    pending: VecDeque<Arc<Snapshot>>,
    pub last: Option<Arc<Snapshot>>,
    failed_submit: Option<Prepared>,
    failure: Option<(u64, Verdict)>,
}

impl Faults {
    pub fn prepare(
        &mut self,
        bank: &Arc<Bank>,
        diagnostics: Vec<crate::predicate::diagnostic::Item>,
    ) -> Result<Prepared, Error> {
        let diagnostic = crate::predicate::diagnostic::Readback::new(diagnostics)?.map(Arc::new);
        let (lanes, size) = bank.snapshot_shape()?;
        if self.size_class != size {
            self.free.clear();
            self.size_class = size;
        }
        let slot = self
            .free
            .pop()
            .map_or_else(|| Slot::new(bank, size).map(Arc::new), Ok)?;
        slot.arm();
        Ok(Prepared {
            slot,
            lanes,
            diagnostic,
        })
    }

    pub fn accept(&mut self, value: u64, prepared: Prepared) {
        let snapshot = Arc::new(Snapshot {
            value,
            slot: prepared.slot,
            lanes: prepared.lanes,
            verdict: OnceLock::new(),
            diagnostic: prepared.diagnostic,
        });
        self.last = Some(snapshot.clone());
        self.pending.push_back(snapshot);
    }

    pub fn cancel(&mut self, prepared: Prepared, lost: bool) {
        if lost {
            // On device loss do not assume the command was never queued.
            self.failed_submit = Some(prepared);
        } else {
            self.recycle(prepared.slot);
        }
    }

    fn recycle(&mut self, slot: Arc<Slot>) {
        if slot.staging.size == self.size_class {
            self.free.push(slot);
        }
    }

    pub fn status(&self) -> Result<(), Error> {
        self.failure
            .map(|(_, verdict)| verdict)
            .or_else(|| self.last.as_ref()?.verdict.get().copied())
            .map_or(Ok(()), Verdict::check)
    }

    pub fn retire(&mut self, value: u64) -> Result<(), Error> {
        while let Some(snapshot) = self.pending.front().filter(|s| s.value <= value) {
            let verdict = snapshot.published();
            if !matches!(verdict, Verdict::Clean) {
                self.failure.get_or_insert((snapshot.value, verdict));
            }
            let retired = self.pending.pop_front().unwrap();
            self.recycle(retired.slot.clone());
        }
        self.failure
            .filter(|(failed, _)| *failed <= value)
            .map_or(Ok(()), |(_, verdict)| verdict.check())
    }
}
