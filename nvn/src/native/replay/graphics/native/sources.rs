//! Stage ownership follows immutable program serials, never a live source reread.
use super::*;

impl Executor {
    pub(in crate::native::replay::graphics) fn graphics_has_native(
        &self,
        runtime: &Runtime,
        state: &Snapshot,
    ) -> Result<bool, Error> {
        for (slot, serial) in state.programs.iter().enumerate() {
            if slot == 5 {
                continue;
            }
            if let Some(serial) = serial {
                let program = runtime.programs.get(serial).ok_or(Error::Object(*serial))?;
                if program.stages.iter().any(|stage| {
                    crate::native::replay::descriptors::nvn_stage(stage.stage) == slot
                        && stage.native.is_some()
                }) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub(super) fn native_graphics_sources(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
        mesh: bool,
    ) -> Result<Vec<BoundSource>, Error> {
        let slots: &[usize] = if mesh { &[6, 7, 1] } else { &[0, 3, 4, 2, 1] };
        let mut sources = Vec::new();
        for &slot in slots {
            if mesh && slot == 6 && state.geometry_mode != 1 {
                continue;
            }
            let Some(serial) = state.programs[slot] else {
                continue;
            };
            let program = runtime.programs.get(&serial).ok_or(Error::Object(serial))?;
            let stage = program
                .stages
                .iter()
                .find(|stage| crate::native::replay::descriptors::nvn_stage(stage.stage) == slot)
                .ok_or(Error::Object(serial))?;
            let source = stage.native.as_ref().ok_or_else(|| {
                Error::Unsupported(
                    "one graphics pipeline mixes portable and original-Ampere sources".into(),
                )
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
                        Arc::new(n::Source::new(source.control(), source.code(), task))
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
        Ok(sources)
    }
}
