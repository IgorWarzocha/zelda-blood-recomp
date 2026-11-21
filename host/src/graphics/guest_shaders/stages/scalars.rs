//! Retain source-only scalar structure while any installed source remains live.
use super::*;
use std::sync::Weak;

struct Entry {
    source: Weak<n::Source>,
    program: n::ScalarProgram,
}

#[derive(Default)]
pub(super) struct Programs {
    entries: HashMap<usize, Entry>,
    inserted: usize,
}

impl Programs {
    pub(super) fn get(
        &mut self,
        source: &Arc<n::Source>,
        analysis: &n::Analysis,
    ) -> n::ScalarProgram {
        let identity = Arc::as_ptr(source) as usize;
        // The weak source keeps its allocation identity unrecyclable. The
        // program retains expression nodes, never queued words or geometry.
        if let Some(entry) = self.entries.get(&identity) {
            return entry.program.clone();
        }
        self.inserted += 1;
        if self.inserted >= 64 {
            self.entries
                .retain(|_, entry| entry.source.strong_count() != 0);
            self.inserted = 0;
        }
        let extents =
            analysis
                .global_roots
                .iter()
                .map(|root| &root.extent)
                .chain(
                    analysis
                        .indexed_global_roots
                        .iter()
                        .map(|root| &root.extent),
                )
                .chain(analysis.image_handle_sources.iter().filter_map(
                    |source| match &source.value {
                        n::ImageHandleValue::Loaded(root) => Some(&root.extent),
                        _ => None,
                    },
                ));
        let expressions =
            extents
                .filter_map(|extent| extent.displacement.as_ref())
                .flat_map(|displacement| displacement.terms.iter())
                .chain(analysis.image_handle_sources.iter().filter_map(
                    |source| match &source.value {
                        n::ImageHandleValue::Scalar(expression) => Some(expression),
                        _ => None,
                    },
                ));
        let program = n::ScalarProgram::new(expressions);
        self.entries.insert(
            identity,
            Entry {
                source: Arc::downgrade(source),
                program: program.clone(),
            },
        );
        program
    }
}
