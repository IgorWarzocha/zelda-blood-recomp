//! NVN graphics records, translated without inventing a host render workload.
mod device;
mod diagnostic;
mod draw;
mod enums;
mod fixed;
mod mesh;
mod native;
mod pipeline;
mod record;
mod registers;
mod render_gate;
mod shading_rate;
mod state;
mod targets;
mod vertex;

use super::{Error, Executor, Runtime};
use crate::record::Body;
use vk::graphics::api as v;

pub(super) use native::recipe::Recipes as NativeRecipes;
pub(super) use native::Stream as DrawStream;
pub(super) use state::Snapshot;
pub(super) use vertex::IndexBounds;

pub(super) struct Attachment {
    pub view: u64,
    pub format: v::Format,
    pub extent: v::Extent2D,
    pub aspect: v::ImageAspectFlags,
}
#[derive(Clone)]
pub(super) struct State {
    _texture_leases: crate::texture_lifetime::Leases,
    _shading_rate_leases: crate::texture_lifetime::Leases,
    snapshot: state::Snapshot,
    base_instance: u32,
    mesh_first: u32,
    mesh_index: u32,
    mesh_dim: [u32; 3],
    mesh_initial_stage: usize,
    // A canonical indirect-argument dependency can cut between launches of
    // one guest command. Queue-state swapping retains the exact next launch.
    mesh_indirect: Option<(
        crate::record::DrawMeshIndirect,
        u32,
        u32,
        Option<native::MeshCount>,
    )>,
}

impl State {
    pub(in crate::native::replay) fn snapshot_has_predicate(&self) -> bool {
        self.snapshot.condition.is_some()
    }

    pub(super) fn native_driver_words(&self, stage: usize) -> [u32; 6] {
        [
            self.base_instance,
            self.mesh_index,
            self.mesh_dim[0],
            self.mesh_dim[1],
            self.mesh_dim[2],
            if stage == self.mesh_initial_stage {
                self.mesh_first
            } else {
                0
            },
        ]
    }

    pub(super) fn native_mesh_first(&self) -> u32 {
        self.mesh_first
    }
    pub(super) fn native_alpha_state(&self) -> (u32, u32) {
        (
            (self.snapshot.color >> 12) & 15,
            self.snapshot.alpha_ref.to_bits(),
        )
    }

    pub(super) fn bound_programs(&self) -> [Option<u64>; 8] {
        self.snapshot.programs
    }

    pub(super) fn bound_vertices(&self) -> &[crate::record::BufferRange; 16] {
        &self.snapshot.vertices
    }
}
impl Default for State {
    fn default() -> Self {
        Self {
            _texture_leases: Default::default(),
            _shading_rate_leases: Default::default(),
            snapshot: state::Snapshot::default(),
            base_instance: 0,
            mesh_first: 0,
            mesh_index: 0,
            mesh_dim: [0; 3],
            mesh_initial_stage: 7,
            mesh_indirect: None,
        }
    }
}

impl Executor {
    pub(super) fn note_draw_recorded(
        &mut self,
        mesh: bool,
        pipeline: u64,
        stages: &[super::native_shader::Prepared],
    ) {
        self.draw_bakes.seal_draw(self.gpu.recorded());
        crate::native::lifecycle::catalog(|| self.native_pipelines.observed_ids());
        crate::native::lifecycle::used("graphics", pipeline, || {
            format!(
                "key={:?} stages={:?}",
                self.native_pipelines.observed_key(pipeline),
                stages
                    .iter()
                    .map(|stage| (
                        stage.artifact.stage,
                        stage.identity,
                        stage.artifact.fingerprint
                    ))
                    .collect::<Vec<_>>()
            )
        });
        if !self.reported_draw {
            self.reported_draw = true;
            eprintln!(
                "nvn: first guest graphics draw recorded (mesh={mesh}); not completion or presentation proof"
            );
        }
    }
    pub(super) fn graphics_command(
        &mut self,
        runtime: &Runtime,
        body: &Body,
    ) -> Result<bool, Error> {
        match body {
            Body::BindProgram(binding) => {
                self.bind_native_program(runtime, binding)?;
                Ok(true)
            }
            Body::Draw(_) | Body::DrawIdx(_) | Body::DrawIdxInd(_) => {
                self.draw_graphics(runtime, body)?;
                Ok(true)
            }
            Body::ClearColor(clear) => {
                self.graphics_clear_color(runtime, clear)?;
                Ok(true)
            }
            Body::ClearDs(clear) => {
                self.graphics_clear_depth(runtime, clear)?;
                Ok(true)
            }
            Body::DiscardColor(index) => {
                self.graphics_discard(runtime, Some(*index))?;
                Ok(true)
            }
            Body::DiscardDs => {
                self.graphics_discard(runtime, None)?;
                Ok(true)
            }
            Body::DrawMesh(draw) => {
                self.graphics_mesh(runtime, draw)?;
                Ok(true)
            }
            Body::DrawMeshInd(draw) => {
                self.graphics_mesh_indirect(runtime, draw)?;
                Ok(true)
            }
            _ => self.graphics_record(body),
        }
    }

    pub(super) fn bind_native_program(
        &mut self,
        runtime: &Runtime,
        binding: &crate::record::BindProgram,
    ) -> Result<(), Error> {
        if binding.stages < 0 || binding.stages & !0xff != 0 {
            return Err(Error::Argument);
        }
        let program = runtime
            .programs
            .get(&binding.program.value())
            .ok_or(Error::Object(binding.program.value()))?;
        for stage in 0..8 {
            if binding.stages & (1 << stage) != 0 {
                let present = program
                    .stages
                    .iter()
                    .any(|s| super::descriptors::nvn_stage(s.stage) == stage);
                self.graphics.snapshot.programs[stage] = present.then_some(binding.program.value());
                if stage == 5 {
                    self.program = present.then_some(binding.program.value());
                }
            }
        }
        Ok(())
    }

    pub(super) fn mesh_driver(&self, stage: usize, bytes: &mut Vec<u8>) {
        if stage == 5 {
            return;
        }
        bytes.resize(bytes.len().max(0x1000), 0);
        bytes[0x610..0x614].copy_from_slice(&2047f32.to_le_bytes());
        for (at, word) in [0x644, 0x648, 0x8e0, 0x8e4, 0x8e8, 0x8f0]
            .into_iter()
            .zip(self.graphics.native_driver_words(stage))
        {
            bytes[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
    }
}
