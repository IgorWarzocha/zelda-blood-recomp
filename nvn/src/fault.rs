//! Per-producer snapshots of the device's sticky, shader-written fault bank.
use crate::{Error, allocation::Buffer, context::Context};
use ash::vk;
use std::{
    collections::VecDeque,
    ptr::NonNull,
    sync::{Arc, OnceLock},
};

const WORDS: usize = 8;
const BYTES: u64 = (WORDS * size_of::<u32>()) as u64;
const ENABLED: u32 = 1;
const MAGIC: u32 = 0x4e56_4e31;

// Optional private attribution: each selected original gets its own sticky
// verdict. Every lane is copied and validated at the same producer boundary.
static SELECTED: std::sync::LazyLock<Result<Vec<[u8; 32]>, Error>> =
    std::sync::LazyLock::new(|| {
        let mut keys = Vec::new();
        for hex in std::env::var("ZELDA_NVN_FAULT_SOURCES")
            .unwrap_or_default()
            .split_whitespace()
        {
            if keys.len() == 256 || !hex.is_ascii() || hex.len() != 64 {
                return Err(Error::Invalid(
                    "expected at most 256 full shader SHA-256 keys",
                ));
            }
            let mut key = [0; 32];
            for (i, byte) in key.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)
                    .map_err(|_| Error::Invalid("invalid shader SHA-256 key"))?;
            }
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        Ok(keys)
    });
fn selected() -> &'static [[u8; 32]] {
    SELECTED
        .as_ref()
        .expect("selection validated at device creation")
}
pub(crate) fn offset(key: &[u8; 32]) -> u64 {
    selected()
        .iter()
        .position(|k| k == key)
        .map_or(0, |i| (i + 1) as u64 * BYTES)
}

pub(crate) fn bank(ctx: &Arc<Context>) -> Result<Arc<Buffer>, Error> {
    let words = [ENABLED, 0, 0, 0, 0, 0, 0, MAGIC];
    let bytes: [u8; BYTES as usize] = std::array::from_fn(|i| words[i / 4].to_le_bytes()[i % 4]);
    let keys = SELECTED
        .as_ref()
        .map_err(|_| Error::Invalid("invalid ZELDA_NVN_FAULT_SOURCES selection"))?;
    Buffer::upload(ctx, &bytes.repeat(1 + keys.len()))
}

/// A permanently mapped, independent GPU destination and its pre-recorded copy.
pub(crate) struct Slot {
    staging: Arc<Buffer>,
    mapped: NonNull<u32>,
    pool: vk::CommandPool,
    pub command: vk::CommandBuffer,
}

// Only the device mutates a slot, before submission or after retirement.
// The one observer of its mapped bytes runs after completion under OnceLock.
unsafe impl Send for Slot {}
unsafe impl Sync for Slot {}

impl Slot {
    fn new(source: &Arc<Buffer>) -> Result<Self, Error> {
        let ctx = &source.ctx;
        let staging = Buffer::readback(ctx, source.size)?;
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
            record_copy(ctx, command, source.handle, staging.handle, source.size)?;
            let mapped = unsafe {
                ctx.vk
                    .map_memory(staging.memory.raw, 0, source.size, vk::MemoryMapFlags::empty())
            }?;
            // On success Vulkan returns a valid mapped address.
            let mapped = NonNull::<u32>::new(mapped.cast()).expect("Vulkan map returned null");
            unsafe { mapped.as_ptr().cast::<[u32; WORDS]>().write([0; WORDS]) };
            Ok((command, mapped))
        };
        match create() {
            Ok((command, mapped)) => Ok(Self {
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

    fn read(&self) -> Verdict {
        let bytes = self.mapped.as_ptr().cast::<[u32; WORDS]>();
        let mut result = Verdict::Clean;
        for i in 0..(self.staging.size / BYTES) as usize {
            let words = unsafe { bytes.add(i).read_volatile() }.map(u32::from_le);
            if words[0] != ENABLED || words[7] != MAGIC {
                return Verdict::Lost;
            }
            if words[1] != 0 || words[2..7] != [0; 5] {
                if let Some(key) = i.checked_sub(1).and_then(|n| selected().get(n)) {
                    eprintln!("nvn: original shader fault key={key:02x?} words={words:x?}");
                }
                result = Verdict::Fault(words);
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
            vk.unmap_memory(self.staging.memory.raw);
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
        ctx.vk
            .begin_command_buffer(command, &vk::CommandBufferBeginInfo::default())?;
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
        ctx.vk.end_command_buffer(command)?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Verdict {
    Clean,
    Fault([u32; WORDS]),
    Lost,
}

impl Verdict {
    fn check(self) -> Result<(), Error> {
        match self {
            Self::Clean => Ok(()),
            Self::Fault(words) => Err(Error::ShaderFault(words)),
            Self::Lost => Err(vk::Result::ERROR_DEVICE_LOST.into()),
        }
    }
}

pub(crate) struct Snapshot {
    pub value: u64,
    slot: Arc<Slot>,
    verdict: OnceLock<Verdict>,
}

impl Snapshot {
    fn published(&self) -> Verdict {
        *self.verdict.get_or_init(|| self.slot.read())
    }

    /// Called only after the exact producer physically completed.
    pub fn verify(&self) -> Result<(), Error> {
        self.published().check()
    }
}

#[derive(Default)]
pub(crate) struct Faults {
    free: Vec<Arc<Slot>>,
    pending: VecDeque<Arc<Snapshot>>,
    pub last: Option<Arc<Snapshot>>,
    failed_submit: Option<Arc<Slot>>,
    failure: Option<(u64, Verdict)>,
}

impl Faults {
    pub fn prepare(&mut self, bank: &Arc<Buffer>) -> Result<Arc<Slot>, Error> {
        let slot = self
            .free
            .pop()
            .map_or_else(|| Slot::new(bank).map(Arc::new), Ok)?;
        slot.arm();
        Ok(slot)
    }

    pub fn accept(&mut self, value: u64, slot: Arc<Slot>) {
        let snapshot = Arc::new(Snapshot {
            value,
            slot,
            verdict: OnceLock::new(),
        });
        self.last = Some(snapshot.clone());
        self.pending.push_back(snapshot);
    }

    pub fn cancel(&mut self, slot: Arc<Slot>, lost: bool) {
        if lost {
            // On device loss do not assume the command was never queued.
            self.failed_submit = Some(slot);
        } else {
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
            self.free.push(snapshot.slot.clone());
            self.pending.pop_front();
        }
        self.failure
            .filter(|(failed, _)| *failed <= value)
            .map_or(Ok(()), |(_, verdict)| verdict.check())
    }
}
