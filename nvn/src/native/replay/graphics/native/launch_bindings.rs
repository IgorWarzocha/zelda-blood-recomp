//! Final stage and launch-parameter bindings, before any draw is issued.
use super::*;

pub(super) struct Bindings {
    pub(super) roots: [u64; n::STAGE_COUNT],
    pub(super) uses: Vec<vk::NativeBufferUse>,
    pub(super) written: Vec<(u64, u64, u64)>,
}

impl Executor {
    pub(super) fn graphics_launch_bindings(
        &mut self,
        stages: &[Prepared],
        indirect: Option<g::IndirectBuffer>,
        mesh: Option<MeshLaunch>,
        diagnostic: Option<vk::NativeBufferUse>,
    ) -> Result<Bindings, Error> {
        let mut roots = [0; n::STAGE_COUNT];
        let mut uses: Vec<_> = diagnostic.into_iter().collect();
        let mut written = Vec::new();
        for stage in stages {
            roots[stage.artifact.stage.native_index()] = stage.root;
            uses.extend_from_slice(&stage.uses);
            written.extend_from_slice(&stage.written);
            if let (Some(args), Some((buffer, offset, _))) = (indirect, stage.driver) {
                self.gpu
                    .copy_buffer(args.buffer, args.offset + 16, buffer, offset + 0x644, 4)
                    .map_err(Error::Renderer)?;
            }
            if let Some(parameters) = mesh.and_then(|launch| launch.parameters) {
                if matches!(stage.artifact.stage, n::Stage::Task | n::Stage::Mesh) {
                    self.gpu
                        .copy_buffer(
                            parameters.buffer,
                            parameters.offset + 12,
                            stage.state,
                            83 * 4,
                            4,
                        )
                        .map_err(Error::Renderer)?;
                }
                if let Some((buffer, offset, _)) = stage.driver {
                    self.gpu
                        .copy_buffer(
                            parameters.buffer,
                            parameters.offset,
                            buffer,
                            offset + 0x8e0,
                            12,
                        )
                        .map_err(Error::Renderer)?;
                    if stage.artifact.stage.nvn_index() == self.graphics.mesh_initial_stage {
                        self.gpu
                            .copy_buffer(
                                parameters.buffer,
                                parameters.offset + 12,
                                buffer,
                                offset + 0x8f0,
                                4,
                            )
                            .map_err(Error::Renderer)?;
                    }
                }
            }
        }
        Ok(Bindings {
            roots,
            uses,
            written,
        })
    }
}
