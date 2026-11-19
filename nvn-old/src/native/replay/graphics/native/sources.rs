//! Stage ownership follows immutable program serials, never a live source reread.
use super::*;
use crate::native::DeviceSession;

pub(super) struct BoundSource {
    pub(super) serial: u64,
    pub(super) source: Arc<n::Source>,
}

/// Selected and task-paired once. Geometry and stage-role consumers refer to
/// this installation, rather than hashing source digests again on every draw.
pub(super) struct SourceSet {
    stages: Box<[BoundSource]>,
    pub id: u64,
    pub vertex: bool,
    pub geometry: bool,
    pub tess_control: bool,
    pub task: bool,
    pub fragment: Option<usize>,
}
impl std::ops::Deref for SourceSet {
    type Target = [BoundSource];
    fn deref(&self) -> &Self::Target {
        &self.stages
    }
}
impl Executor {
    pub(super) fn native_graphics_sources(
        &mut self,
        runtime: &DeviceSession,
        state: &Snapshot,
        mesh: bool,
    ) -> Result<Arc<SourceSet>, Error> {
        let selection = (state.programs, mesh, mesh && state.geometry_mode == 1);
        if let Some(sources) = self.programs.graphics.assembly.sources.get(&selection) {
            return Ok(sources);
        }
        let slots: &[usize] = if mesh { &[6, 7, 1] } else { &[0, 3, 4, 2, 1] };
        let mut sources = Vec::new();
        for &slot in slots {
            if mesh && slot == 6 && state.geometry_mode != 1 {
                continue;
            }
            let Some(serial) = state.programs[slot] else {
                continue;
            };
            let program = runtime
                .shared
                .programs
                .get(&serial)
                .ok_or(Error::Object(serial))?;
            let stage = program
                .stages
                .iter()
                .find(|stage| crate::native::replay::descriptors::nvn_stage(stage.stage) == slot)
                .ok_or(Error::Object(serial))?;
            let source = stage.native.as_ref().ok_or_else(|| {
                Error::Unsupported("graphics requires an original Ampere source".into())
            })?;
            sources.push(BoundSource {
                serial,
                source: Arc::clone(source),
            });
        }
        if mesh {
            let task = sources
                .iter()
                .find(|bound| {
                    bound
                        .source
                        .info()
                        .is_ok_and(|info| info.stage == n::Stage::Task)
                })
                .map(|bound| Arc::clone(&bound.source));
            let task_id = task.as_ref().map(|source| source.identity());
            if let Some(index) = sources.iter().position(|bound| {
                bound
                    .source
                    .info()
                    .is_ok_and(|info| info.stage == n::Stage::Mesh)
            }) {
                let source = &sources[index].source;
                if source.task().map(|task| task.identity()) != task_id {
                    // Pair the actual ordered bindings, including separately
                    // loaded programs and mesh-only mode. Do not reread guest
                    // arenas or keep the ProgramSetShaders task after rebinding.
                    let key = (source.identity(), task_id);
                    let paired = self.native_mesh_pairs.entry(key).or_insert_with(|| {
                        n::Source::shared(source.control(), source.code(), task)
                    });
                    sources[index].source = Arc::clone(paired);
                }
            }
        }
        let first = if mesh {
            n::Stage::Mesh
        } else {
            n::Stage::Vertex
        };
        if !sources
            .iter()
            .any(|bound| bound.source.info().is_ok_and(|info| info.stage == first))
        {
            return Err(Error::Unsupported(format!(
                "native draw has no {first:?} source"
            )));
        }
        let assembly = &mut self.programs.graphics.assembly;
        assembly.next_source_set = assembly
            .next_source_set
            .checked_add(1)
            .ok_or(Error::Argument)?;
        let mut installed = SourceSet {
            stages: sources.into(),
            id: assembly.next_source_set,
            vertex: false,
            geometry: false,
            tess_control: false,
            task: false,
            fragment: None,
        };
        for (index, bound) in installed.stages.iter().enumerate() {
            match bound.source.info().map(|info| info.stage) {
                Ok(n::Stage::Vertex) => installed.vertex = true,
                Ok(n::Stage::Geometry) => installed.geometry = true,
                Ok(n::Stage::TessControl) => installed.tess_control = true,
                Ok(n::Stage::Task) => installed.task = true,
                Ok(n::Stage::Fragment) => installed.fragment = Some(index),
                _ => {}
            }
        }
        let sources = Arc::new(installed);
        self.programs
            .graphics
            .assembly
            .sources
            .insert(selection, sources.clone());
        Ok(sources)
    }
}
