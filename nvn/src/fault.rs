//! Per-producer snapshots of the device's sticky, shader-written fault bank.
mod bank;
mod prefix;
use crate::{Error, allocation::Buffer, context::Context};
use ash::vk;
pub(crate) use bank::Bank;
pub(crate) use prefix::{Prefix, Prefixes};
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
            record_copy(ctx, command, source.handle, staging.handle, 0, size);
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
    offset: u64,
    size: u64,
) {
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
            .offset(offset)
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
                dst_offset: offset,
                size,
            }],
        );
        ctx.vk.cmd_pipeline_barrier2(
            command,
            &vk::DependencyInfo::default().buffer_memory_barriers(&after),
        );
    }
}

/// The caller's original completion and host acquire cover these exact lanes.
fn read_verdict(bank: &Bank, mapped: NonNull<u32>, lanes: usize, producer: u64) -> Verdict {
    let bytes = mapped.as_ptr().cast::<[u32; WORDS]>();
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
                let Some(key) = bank.key(i) else {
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
            } => {
                let guest = u64::from(words[2]) | (u64::from(words[3]) << 32);
                let access = words[5];
                let image_hint = if access & 8 != 0 {
                    format!(
                        " tex=0x{:x}({}) sampler=0x{:x}({})",
                        words[2] & 0xfffff,
                        words[2] & 0xfffff,
                        words[2] >> 20,
                        words[2] >> 20
                    )
                } else {
                    String::new()
                };
                eprintln!(
                    "nvn: shader fault count={} guest=0x{guest:x}{image_hint} site={} (inst={}) access=0x{access:x} bytes={}",
                    words[1],
                    words[4],
                    words[4] / 16,
                    words[6]
                );
                Err(Error::ShaderFault(words))
            }
            Self::Fault {
                words,
                source: Some(source),
            } => Err(Error::AttributedShaderFault { source, words }),
            Self::Lost => Err(vk::Result::ERROR_DEVICE_LOST.into()),
        }
    }
}

#[inline]
pub(super) fn fence_direct_read() {
    std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
    #[cfg(target_arch = "x86_64")]
    // SAFETY: SSE2 is baseline on x86_64; orders WB completion load before WC BAR loads.
    unsafe {
        std::arch::x86_64::_mm_lfence();
    }
}

/// Shared empty primary command buffer used only for seamless `event_points.rs`
/// compatibility when ReBAR direct reads eliminate the fault-snapshot copy CB.
struct NoopCommand {
    device: native_vk::graphics::RetainedDevice,
    pool: vk::CommandPool,
    command: vk::CommandBuffer,
}

unsafe impl Send for NoopCommand {}
unsafe impl Sync for NoopCommand {}

impl NoopCommand {
    fn new(ctx: &Context) -> Result<Self, Error> {
        let pool = unsafe {
            ctx.vk.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(ctx.family),
                None,
            )
        }?;
        let init = || -> Result<vk::CommandBuffer, Error> {
            let command = unsafe {
                ctx.vk.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
            }?[0];
            unsafe {
                ctx.vk.begin_command_buffer(
                    command,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::SIMULTANEOUS_USE),
                )?;
                ctx.vk.end_command_buffer(command)?;
            }
            Ok(command)
        };
        match init() {
            Ok(command) => Ok(Self {
                device: ctx.renderer.clone(),
                pool,
                command,
            }),
            Err(error) => {
                unsafe { ctx.vk.destroy_command_pool(pool, None) };
                Err(error)
            }
        }
    }
}

impl Drop for NoopCommand {
    fn drop(&mut self) {
        unsafe { self.device.device().destroy_command_pool(self.pool, None) };
    }
}

enum Backing {
    Direct {
        bank: Arc<Bank>,
        mapped: NonNull<u32>,
        noop: Arc<NoopCommand>,
    },
    Staging(Arc<Slot>),
}

unsafe impl Send for Backing {}
unsafe impl Sync for Backing {}

pub(crate) struct Snapshot {
    pub value: u64,
    backing: Backing,
    lanes: usize,
    verdict: OnceLock<Verdict>,
    diagnostic: Option<Arc<crate::predicate::diagnostic::Readback>>,
}

impl Snapshot {
    fn published(&self) -> Verdict {
        *self.verdict.get_or_init(|| {
            let verdict = match &self.backing {
                Backing::Direct { bank, mapped, .. } => {
                    fence_direct_read();
                    read_verdict(bank, *mapped, self.lanes, self.value)
                }
                Backing::Staging(slot) => {
                    read_verdict(&slot.bank, slot.mapped, self.lanes, self.value)
                }
            };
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

    #[inline]
    pub fn is_verified_clean(&self) -> bool {
        matches!(self.verdict.get(), Some(Verdict::Clean))
    }
}

pub(crate) struct Prepared {
    backing: Backing,
    lanes: usize,
    diagnostic: Option<Arc<crate::predicate::diagnostic::Readback>>,
}

impl Prepared {
    pub fn into_snapshot(self, value: u64) -> Arc<Snapshot> {
        Arc::new(Snapshot {
            value,
            backing: self.backing,
            lanes: self.lanes,
            verdict: OnceLock::new(),
            diagnostic: self.diagnostic,
        })
    }

    pub fn diagnostic_command(&self) -> Option<vk::CommandBuffer> {
        self.diagnostic.as_ref().map(|d| d.command())
    }

    /// Returns `Some(cmd)` only when the staging fallback requires an explicit
    /// GPU copy command buffer. Direct ReBAR snapshots emit zero copy CBs.
    pub fn copy_command(&self) -> Option<vk::CommandBuffer> {
        match &self.backing {
            Backing::Direct { .. } => None,
            Backing::Staging(slot) => Some(slot.command),
        }
    }

    pub fn command(&self) -> vk::CommandBuffer {
        match &self.backing {
            Backing::Direct { noop, .. } => noop.command,
            Backing::Staging(slot) => slot.command,
        }
    }
}

#[derive(Default)]
pub(crate) struct Faults {
    free: Vec<Arc<Slot>>,
    noop: Option<Arc<NoopCommand>>,
    size_class: u64,
    pending: VecDeque<Arc<Snapshot>>,
    pub last: Option<Arc<Snapshot>>,
    failed_submit: Vec<Prepared>,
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
        if let Some(mapped) = bank.direct_mapped() {
            let noop = match &self.noop {
                Some(noop) => noop.clone(),
                None => {
                    let noop = Arc::new(NoopCommand::new(&bank.buffer.ctx)?);
                    self.noop = Some(noop.clone());
                    noop
                }
            };
            return Ok(Prepared {
                backing: Backing::Direct {
                    bank: bank.clone(),
                    mapped,
                    noop,
                },
                lanes,
                diagnostic,
            });
        }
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
            backing: Backing::Staging(slot),
            lanes,
            diagnostic,
        })
    }

    pub fn accept(&mut self, value: u64, prepared: Prepared) {
        let snapshot = prepared.into_snapshot(value);
        self.accept_snapshot(snapshot);
    }

    pub fn accept_snapshot(&mut self, snapshot: Arc<Snapshot>) {
        self.last = Some(snapshot.clone());
        self.pending.push_back(snapshot);
    }

    pub fn cancel_snapshot(&mut self, snapshot: Arc<Snapshot>, lost: bool) {
        if lost {
            self.pending.push_back(snapshot);
        } else if let Ok(snapshot) = Arc::try_unwrap(snapshot)
            && let Backing::Staging(slot) = snapshot.backing
        {
            self.recycle(slot);
        }
    }

    pub fn cancel(&mut self, prepared: Prepared, lost: bool) {
        if lost {
            // On device loss do not assume the command was never queued.
            self.failed_submit.push(prepared);
        } else if let Backing::Staging(slot) = prepared.backing {
            self.recycle(slot);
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
            if let Backing::Staging(slot) = &retired.backing {
                self.recycle(slot.clone());
            }
        }
        self.failure
            .filter(|(failed, _)| *failed <= value)
            .map_or(Ok(()), |(_, verdict)| verdict.check())
    }
}
