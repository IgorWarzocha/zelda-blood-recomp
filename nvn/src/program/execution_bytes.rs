//! Opt-in snapshots at the selected action, before any following writer.
use super::images::Images;
use crate::{
    Error, PhysicalSlice, Surface, TextureRegion, TextureView,
    allocation::Span,
    context::Context,
    execute::{ExecutionProbe, ExecutionStatistics, Launch},
    output::AttachmentSlot,
    readback::{self, Slice},
    region::TransferRegions,
};
use ash::vk::{self, AccessFlags2 as A, Handle, PipelineStageFlags2 as P};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
};

const BUDGET: u64 = 512 << 20;
static PLANNED: AtomicU64 = AtomicU64::new(0);
const REPLAY: u64 = u64::MAX;
const PUBLISHED: u64 = u64::MAX - 1;

pub(crate) fn directory() -> Option<&'static Path> {
    static DIRECTORY: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIRECTORY
        .get_or_init(|| {
            let path = PathBuf::from(std::env::var_os("ZELDA_RGP_EXECUTION_BYTES")?);
            if path.is_absolute() && path.is_dir() {
                Some(path)
            } else {
                eprintln!("nvn.execution_bytes phase=disabled reason=output-not-an-existing-absolute-directory");
                None
            }
        })
        .as_deref()
}

pub(crate) struct Captures {
    entries: Vec<Capture>,
    receipt: AtomicU64,
    program: AtomicUsize,
}

impl Captures {
    pub(super) fn new(entries: Vec<Capture>) -> Option<Self> {
        (!entries.is_empty()).then(|| Self {
            entries,
            receipt: AtomicU64::new(0),
            program: AtomicUsize::new(0),
        })
    }

    pub(super) fn accept(&self, receipt: u64, program: usize) {
        // A recording can be submitted again. Two accepted issuances before
        // publication make these private staging bytes ambiguous, even if both
        // end up on the same physical timeline point.
        match self.receipt.compare_exchange(0, receipt, Relaxed, Relaxed) {
            Ok(_) => self.program.store(program, Relaxed),
            Err(PUBLISHED | REPLAY) => (),
            Err(_) => {
                self.receipt.store(REPLAY, Relaxed);
                for capture in &self.entries {
                    capture.decline(&"replayed-before-publication");
                }
            }
        }
    }

    pub(super) fn retire(&self, (timeline, receipt): (u64, u64)) {
        if receipt < PUBLISHED
            && self
                .receipt
                .compare_exchange(receipt, PUBLISHED, Relaxed, Relaxed)
                .is_ok()
        {
            let program = self.program.load(Relaxed);
            for (action, capture) in self.entries.iter().enumerate() {
                if let Err(error) = capture.publish(timeline, receipt, program, action) {
                    capture.decline(&error);
                }
            }
        }
    }
}

pub(super) struct Capture {
    id: u64,
    stage: Slice,
    stats: Arc<ExecutionStatistics>,
    guards: Vec<(PhysicalSlice, Bytes)>,
    images: Vec<(Surface, vk::BufferImageCopy, Bytes)>,
    declined_images: usize,
}

struct Bytes {
    kind: String,
    details: String,
    offset: u64,
    len: u64,
}

#[derive(Default)]
struct Layout {
    end: u64,
    align: u64,
}

impl Layout {
    fn add(&mut self, kind: String, details: String, len: u64, align: u64) -> Result<Bytes, Error> {
        let offset = self
            .end
            .checked_next_multiple_of(align)
            .ok_or(Error::Invalid("capture alignment overflow"))?;
        let end = offset
            .checked_add(len)
            .filter(|&end| end <= BUDGET)
            .ok_or(Error::Invalid("capture exceeds byte budget"))?;
        self.end = end;
        self.align = self.align.max(align);
        Ok(Bytes {
            kind,
            details,
            offset,
            len,
        })
    }
}

impl Capture {
    pub(super) fn prepare(
        ctx: &Arc<Context>,
        launch: &Launch,
        probe: &mut ExecutionProbe<'_>,
        gated: bool,
    ) -> Option<Self> {
        directory()?;
        let id = probe.id();
        let planned = if gated {
            Err(Error::Invalid(
                "conditional action not qualified for snapshot",
            ))
        } else {
            Self::plan(ctx, launch, probe)
        };
        match planned {
            Ok(capture) => Some(capture),
            Err(error) => {
                eprintln!("nvn.execution_bytes phase=declined id={id:016x} reason={error:?}");
                None
            }
        }
    }

    fn plan(
        ctx: &Arc<Context>,
        launch: &Launch,
        probe: &mut ExecutionProbe<'_>,
    ) -> Result<Self, Error> {
        let id = probe.id();
        let mut layout = Layout {
            end: ExecutionStatistics::BYTES,
            align: 8,
        };
        let mut guards = Vec::new();
        for (i, (tic, ordinal)) in launch.execution_guards().enumerate() {
            // The private ordinal is the original GPU guard verdict read by
            // this action. The TIC is the adjacent consumer-time snapshot,
            // not a second observation of an earlier shader instruction.
            for (src, len, role) in [(tic, 32, "tic-at-consumer"), (ordinal, 4, "guard-ordinal")] {
                if src.size() != len || src.span.offset % 4 != 0 {
                    return Err(Error::Invalid("null guard copy operands"));
                }
                let bytes = layout.add(
                    format!("{role}-{i}"),
                    format!("bda={:#x}", src.address()),
                    len,
                    4,
                )?;
                guards.push((src.clone(), bytes));
            }
        }
        let mut images = Vec::new();
        let mut declined_images = 0;
        launch.execution_outputs(|view, attachment, role| {
            let checkpoint = images.len();
            let end = layout.end;
            if let Err(error) = append_image(launch, view, attachment, &role, &mut layout, &mut images) {
                images.truncate(checkpoint);
                layout.end = end;
                declined_images += 1;
                eprintln!("nvn.execution_bytes phase=image-declined id={id:016x} role={role} reason={error:?}");
            }
        });
        PLANNED
            .try_update(Relaxed, Relaxed, |used| {
                (used + layout.end <= BUDGET).then_some(used + layout.end)
            })
            .map_err(|_| Error::Invalid("execution capture process budget exhausted"))?;
        // No shared ready/cache artifacts. This staging is private to the
        // encoded action through its real retirement, including repeated use.
        let staged = readback::Arena::default().take(ctx, layout.end, layout.align);
        let stage = staged.inspect_err(|_| {
            PLANNED.fetch_sub(layout.end, Relaxed);
        })?;
        let stats = probe.arm_statistics(ctx).inspect_err(|_| {
            PLANNED.fetch_sub(layout.end, Relaxed);
        })?;
        Ok(Self {
            id,
            stage,
            stats,
            guards,
            images,
            declined_images,
        })
    }

    pub(super) fn before(&self, ctx: &Context, cmd: vk::CommandBuffer) {
        // Also orders the prior issuance's query copy and private staging
        // writes against reset/write if a sealed recording is replayed.
        barrier(
            ctx,
            cmd,
            P::ALL_COMMANDS,
            A::MEMORY_WRITE,
            P::ALL_COMMANDS,
            A::MEMORY_READ | A::MEMORY_WRITE,
        );
        self.stats.reset(cmd);
        let dst = self.stage.span();
        for (src, part) in &self.guards {
            unsafe {
                ctx.vk.cmd_copy_buffer(
                    cmd,
                    src.span.buffer.handle,
                    dst.buffer.handle,
                    &[vk::BufferCopy {
                        src_offset: src.span.offset,
                        dst_offset: dst.offset + part.offset,
                        size: part.len,
                    }],
                );
            }
        }
    }

    pub(super) fn after(&self, ctx: &Context, cmd: vk::CommandBuffer, images: &mut Images) {
        let dst = self.stage.span();
        self.stats.copy(cmd, dst);
        for (surface, copy, part) in &self.images {
            TransferRegions {
                image: surface.clone(),
                buffer: Span {
                    buffer: dst.buffer.clone(),
                    offset: dst.offset + part.offset,
                    len: part.len,
                },
                ranges: Vec::new(),
                read: true,
                regions: vec![copy.buffer_offset(dst.offset + part.offset)],
            }
            .record(cmd);
            images.copy_read(surface);
        }
        readback::host_visibility(ctx, cmd, dst);
        // Capture-only reads must finish against *any* later writer (including
        // a guest alias bridged in another segment or physical program).
        barrier(ctx, cmd, P::COPY, A::NONE, P::ALL_COMMANDS, A::NONE);
    }

    fn decline(&self, error: &dyn std::fmt::Debug) {
        eprintln!(
            "nvn.execution_bytes phase=declined id={:016x} reason={error:?}",
            self.id
        );
    }

    fn publish(
        &self,
        timeline: u64,
        receipt: u64,
        program: usize,
        action: usize,
    ) -> io::Result<()> {
        let id = self.id;
        let out = directory().unwrap().join(format!("{id:016x}"));
        fs::create_dir(&out)?;
        // Safety: accepted physical receipt reached, no intervening issuance
        // can have overwritten staging, and each transferred range was released.
        let bytes = |offset, len| unsafe { self.stage.range_completed(offset, len) };
        let word = |offset| u64::from_le_bytes(bytes(offset, 8).try_into().unwrap());
        let available = word(8);
        let count = (available != 0).then(|| word(0));
        let invocation_text = count.map_or_else(|| "-".to_owned(), |count| count.to_string());
        let mut index = fs::File::create(out.join("capture.partial"))?;
        writeln!(
            index,
            "id\ttimeline\treceipt\tprogram\taction\tinvocations\tavailable\timage_rows\tdeclined_image_views"
        )?;
        writeln!(
            index,
            "{id:016x}\t{timeline}\t{receipt}\t{program}\t{action}\t{invocation_text}\t{available}\t{}\t{}",
            self.images.len(),
            self.declined_images
        )?;
        writeln!(index, "kind\tbytes\tactual_operand")?;
        for (n, part) in self
            .guards
            .iter()
            .map(|(_, part)| part)
            .chain(self.images.iter().map(|(_, _, part)| part))
            .enumerate()
        {
            if count.unwrap_or(0) == 0 {
                break;
            }
            let file = format!("{n:03}-{}.bin", part.kind);
            fs::write(out.join(&file), bytes(part.offset, part.len))?;
            writeln!(index, "{file}\t{}\t{}", part.len, part.details)?;
        }
        drop(index);
        fs::rename(out.join("capture.partial"), out.join("capture.tsv"))?;
        eprintln!(
            "nvn.execution_bytes phase=retired id={id:016x} timeline={timeline} receipt={receipt} invocations={invocation_text} available={available}"
        );
        Ok(())
    }
}

fn append_image(
    launch: &Launch,
    view: &TextureView,
    attachment: Option<AttachmentSlot>,
    role: &str,
    layout: &mut Layout,
    images: &mut Vec<(Surface, vk::BufferImageCopy, Bytes)>,
) -> Result<(), Error> {
    let surface = view.surface();
    let image = &surface.0;
    let info = view.info();
    if image.info.samples != 1
        || image.astc.is_some()
        || !image.info.usage.contains(vk::ImageUsageFlags::TRANSFER_SRC)
        || info.levels.len() != 1
    {
        return Err(Error::Invalid(
            "no validated single-sample single-mip transfer source",
        ));
    }
    let level = info.levels.start;
    let (aspect, layers, offset, extent) = if let Some(slot) = attachment {
        if launch.attachment_stores().op(slot) != vk::AttachmentStoreOp::STORE
            || image.info.kind != vk::ImageType::TYPE_2D
            || info.layers.is_empty()
        {
            return Err(Error::Invalid("no existing attachment STORE in a 2D view"));
        }
        let area = launch.draw().unwrap().area;
        if area.offset.x < 0 || area.offset.y < 0 {
            return Err(Error::Invalid("negative render area"));
        }
        // Draw::begin uses layer_count=1, no multiview.
        (
            slot.aspect(),
            info.layers.start..info.layers.start + 1,
            [area.offset.x as u32, area.offset.y as u32, 0],
            [area.extent.width, area.extent.height, 1],
        )
    } else {
        if image.info.kind == vk::ImageType::TYPE_3D && info.kind != vk::ImageViewType::TYPE_3D {
            return Err(Error::Invalid("3D slice view not qualified"));
        }
        (
            info.aspects,
            info.layers.clone(),
            [0; 3],
            image.info.extent.map(|n| (n >> level).max(1)),
        )
    };
    for layer in layers {
        let region = TextureRegion {
            level,
            layer,
            offset,
            extent,
            aspects: aspect,
        }
        .prepare(surface)?;
        if !region.alignment.is_power_of_two() {
            return Err(Error::Invalid("non-power-of-two copy alignment"));
        }
        let part = layout.add(
            role.to_owned(),
            format!(
                "surface={} image={:#x} view={:#x} base_format={} view_format={} swizzle={:?} mip={level} layer={layer} aspect={} offset={offset:?} extent={extent:?}",
                surface.identity(), image.handle.as_raw(), view.0.handle.as_raw(), image.format.as_raw(),
                info.format.as_raw(), info.swizzle, aspect.as_raw(),
            ),
            region.size, region.alignment,
        )?;
        images.push((surface.clone(), region.copy, part));
    }
    Ok(())
}

fn barrier(ctx: &Context, cmd: vk::CommandBuffer, src: P, src_access: A, dst: P, dst_access: A) {
    let barriers = [vk::MemoryBarrier2::default()
        .src_stage_mask(src)
        .src_access_mask(src_access)
        .dst_stage_mask(dst)
        .dst_access_mask(dst_access)];
    unsafe {
        ctx.vk.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().memory_barriers(&barriers),
        )
    }
}
