//! Optional hardware execution and SQTT attribution without PSO capture flags.
use super::{Action, Launch};
use crate::{Error, allocation::Span, context::Context};
use ash::vk::{self, Handle};
use std::{
    ffi::CString,
    fmt::Write,
    path::PathBuf,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

const MAX_PER_STAGE: u32 = 48;
static COUNTS: [AtomicU32; 32] = [const { AtomicU32::new(0) }; 32];
static GENERATED: AtomicU32 = AtomicU32::new(0);

fn execution_armed() -> bool {
    static TRIGGER: OnceLock<Option<PathBuf>> = OnceLock::new();
    static ARMED: AtomicBool = AtomicBool::new(false);
    if ARMED.load(Ordering::Relaxed) {
        return true;
    }
    let trigger =
        TRIGGER.get_or_init(|| std::env::var_os("ZELDA_RGP_EXECUTION_ARM").map(PathBuf::from));
    if trigger.as_ref().is_some_and(|path| !path.is_file()) {
        return false;
    }
    if !ARMED.swap(true, Ordering::Relaxed) && trigger.is_some() {
        eprintln!("nvn.rgp_execution phase=armed; prior recordings lack execution regions");
    }
    true
}

pub(crate) struct ExecutionProbe<'a> {
    id: u64,
    label: CString,
    cmd: vk::CommandBuffer,
    debug: &'a ash::ext::debug_utils::Device,
    stage: vk::ShaderStageFlags,
    statistics: Option<Arc<ExecutionStatistics>>,
}

impl ExecutionProbe<'_> {
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// Attach to a qualified byte capture, before rendering begins. The
    /// capture owner must retain the returned pool through command retirement.
    pub(crate) fn arm_statistics(
        &mut self,
        ctx: &Arc<Context>,
    ) -> Result<Arc<ExecutionStatistics>, Error> {
        use vk::{QueryPipelineStatisticFlags as S, ShaderStageFlags as Stage};
        if self.statistics.is_some() || !ctx.renderer.pipeline_statistics_query() {
            return Err(Error::Invalid("selected pipeline statistics unavailable"));
        }
        let counter = match self.stage {
            Stage::COMPUTE => S::COMPUTE_SHADER_INVOCATIONS,
            Stage::VERTEX => S::VERTEX_SHADER_INVOCATIONS,
            Stage::FRAGMENT => S::FRAGMENT_SHADER_INVOCATIONS,
            _ => {
                return Err(Error::Invalid(
                    "no qualified statistics counter for selected stage",
                ));
            }
        };
        let info = vk::QueryPoolCreateInfo::default()
            .query_type(vk::QueryType::PIPELINE_STATISTICS)
            .pipeline_statistics(counter)
            .query_count(1);
        let pool = unsafe { ctx.vk.create_query_pool(&info, None)? };
        let statistics = Arc::new(ExecutionStatistics {
            ctx: ctx.clone(),
            pool,
        });
        self.statistics = Some(statistics.clone());
        Ok(statistics)
    }

    pub(super) fn around(&self, action: impl FnOnce()) {
        let label = vk::DebugUtilsLabelEXT::default().label_name(&self.label);
        unsafe { self.debug.cmd_begin_debug_utils_label(self.cmd, &label) };
        if let Some(stats) = &self.statistics {
            unsafe {
                stats.ctx.vk.cmd_begin_query(
                    self.cmd,
                    stats.pool,
                    0,
                    vk::QueryControlFlags::empty(),
                )
            };
        }
        action();
        if let Some(stats) = &self.statistics {
            unsafe { stats.ctx.vk.cmd_end_query(self.cmd, stats.pool, 0) };
        }
        unsafe { self.debug.cmd_end_debug_utils_label(self.cmd) };
    }
}

pub(crate) struct ExecutionStatistics {
    ctx: Arc<Context>,
    pool: vk::QueryPool,
}

impl ExecutionStatistics {
    // One hardware counter, followed by its Vulkan availability word.
    pub(crate) const BYTES: u64 = 16;

    pub(crate) fn reset(&self, cmd: vk::CommandBuffer) {
        // Queued outside dynamic rendering, including on a repeat issue.
        unsafe { self.ctx.vk.cmd_reset_query_pool(cmd, self.pool, 0, 1) };
    }

    pub(crate) fn copy(&self, cmd: vk::CommandBuffer, dst: &Span) {
        assert!(dst.offset % 8 == 0 && dst.len >= Self::BYTES);
        unsafe {
            self.ctx.vk.cmd_copy_query_pool_results(
                cmd,
                self.pool,
                0,
                1,
                dst.buffer.handle,
                dst.offset,
                Self::BYTES,
                vk::QueryResultFlags::TYPE_64
                    | vk::QueryResultFlags::WAIT
                    | vk::QueryResultFlags::WITH_AVAILABILITY,
            )
        }
    }
}

impl Drop for ExecutionStatistics {
    fn drop(&mut self) {
        unsafe { self.ctx.vk.destroy_query_pool(self.pool, None) };
    }
}

impl Launch {
    pub(crate) fn execution_selected(&self) -> bool {
        self.pipeline.execution_stage().is_some()
    }

    pub(crate) fn decline_generated_execution_probe(&self) {
        if self.pipeline.0.ctx.renderer.execution_labels().is_none() {
            return;
        }
        if let Some((key, _)) = self.pipeline.execution_stage() {
            let flag = 1_u32 << key;
            if GENERATED.fetch_or(flag, Ordering::Relaxed) & flag == 0 {
                eprintln!(
                    "nvn.rgp_execution phase=declined selector={} reason=generated_draw_sequence",
                    key + 1
                );
            }
        }
    }

    pub(crate) fn prepare_execution_probe(
        &self,
        cmd: vk::CommandBuffer,
    ) -> Option<ExecutionProbe<'_>> {
        let debug = self.pipeline.0.ctx.renderer.execution_labels()?;
        let (key, stage) = self.pipeline.execution_stage()?;
        if !execution_armed() {
            return None;
        }
        let handle = self.pipeline.executable().ok().flatten()?;
        let ordinal = COUNTS[key]
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n <= MAX_PER_STAGE).then_some(n + 1)
            })
            .ok()?;
        if ordinal == MAX_PER_STAGE {
            eprintln!(
                "nvn.rgp_execution phase=truncated selector={} limit={MAX_PER_STAGE}",
                key + 1
            );
            return None;
        }
        let id = ((key as u64 + 1) << 32) | (u64::from(ordinal) + 1);
        let mut details = String::new();
        self.pipeline.append_shader_identities(&mut details);
        match &self.action {
            Action::Dispatch(groups, _) => {
                let _ = write!(details, " groups={groups:?}");
            }
            Action::Indirect(args, _) => {
                let _ = write!(details, " indirect_args=0x{:x}", args.address());
            }
            Action::Draw(draw) => {
                describe_draw(&mut details, draw);
            }
        }
        for output in self.image_uses().iter().filter(|row| row.writes()) {
            let _ = write!(
                details,
                " write_image=(image=0x{:x},source={})",
                output.surface.0.handle.as_raw(),
                output.surface.identity(),
            );
        }
        for (tic, result) in self.execution_guards() {
            let _ = write!(
                details,
                " tic=0x{:x}:ordinal_word=0x{:x}",
                tic.address(),
                result.address()
            );
        }
        eprintln!(
            "nvn.rgp_execution phase=record id={id:016x} cmd=0x{:x} pso={} pipeline=0x{:x} kind={} statistic_stage={:?}{}",
            cmd.as_raw(),
            self.pipeline.identity(),
            handle.as_raw(),
            self.kind(),
            stage,
            details,
        );
        Some(ExecutionProbe {
            id,
            label: CString::new(format!("zelda-op-{id:016x}")).unwrap(),
            cmd,
            debug,
            stage,
            statistics: None,
        })
    }

    pub(crate) fn execution_guards(
        &self,
    ) -> impl Iterator<Item = (&crate::PhysicalSlice, &crate::PhysicalSlice)> {
        self.packet
            .null_checks
            .iter()
            .flat_map(|checks| checks.iter().map(crate::NullCheck::diagnostic_operands))
    }
}

fn describe_draw(details: &mut String, draw: &crate::Draw) {
    use crate::DrawArgs;
    let _ = write!(
        details,
        " area={:?} viewport={:?} scissor={:?}",
        draw.area, draw.viewport, draw.scissor
    );
    let _ = match &draw.args {
        DrawArgs::Direct(args) => write!(details, " draw={args:?}"),
        DrawArgs::Indexed(args) => write!(details, " indexed={args:?}"),
        DrawArgs::Mesh { groups } => write!(details, " mesh_groups={groups:?}"),
        DrawArgs::MeshIndirect { source } => {
            write!(details, " mesh_indirect_args=0x{:x}", source.address())
        }
        DrawArgs::Indirect {
            source,
            indexed,
            count,
            stride,
        } => write!(
            details,
            " indirect_args=0x{:x} indexed={indexed} count={count} stride={stride}",
            source.address()
        ),
    };
    for (kind, slot, view) in draw
        .colors
        .iter()
        .enumerate()
        .filter_map(|(i, v)| v.as_ref().map(|v| ("color", i, v)))
        .chain(draw.depth.iter().map(|v| ("depth", 0, v)))
        .chain(draw.stencil.iter().map(|v| ("stencil", 0, v)))
    {
        let _ = write!(
            details,
            " {kind}{slot}=(image=0x{:x},view=0x{:x},source={},format={},mip={:?},layers={:?})",
            view.surface().0.handle.as_raw(),
            view.0.handle.as_raw(),
            view.surface().identity(),
            view.info().format.as_raw(),
            view.info().levels,
            view.info().layers,
        );
    }
}
