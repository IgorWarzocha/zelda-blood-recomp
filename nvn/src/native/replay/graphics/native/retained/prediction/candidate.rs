//! Rebuild hypotheses through the same checked products and ordinary PSO key.
use super::*;

impl Candidate {
    pub(super) fn description(&self) -> String {
        match self {
            Self::Fetch(candidate) => format!(
                "target={} donor={} distinct_stage_pairs={} pending_only={} attributes={:?}",
                families::hex(&candidate.source),
                families::hex(&candidate.donor),
                candidate.support,
                candidate.pending_only,
                candidate.fetch.attributes,
            ),
            Self::Image(candidate) => format!(
                "record={} source={} prior={} canonical={} stage_index={} rank={} source_rank={} interface_rank={} state_rank={} retained_groups={:?}",
                families::hex(&candidate.record),
                families::hex(&candidate.stage.source),
                families::hex(&candidate.stage.request),
                families::hex(&candidate.stage.identity),
                candidate.stage_index,
                candidate.rank,
                candidate.source_rank,
                candidate.interface_rank,
                candidate.state_rank,
                candidate.stage.retained_groups,
            ),
        }
    }

    pub(super) fn rebuild(
        &self,
        executor: &mut Executor,
        root: &Path,
    ) -> Result<Option<(Job, native_shader::pipeline::Key)>, Error> {
        let (path, expected_record, alternative) = match self {
            Self::Fetch(candidate) => (
                candidate.path.as_path(),
                candidate.source,
                rebuild::Alternative::Fetch(&candidate.fetch),
            ),
            Self::Image(candidate) => (
                candidate.path.as_path(),
                candidate.record,
                rebuild::Alternative::Image {
                    index: candidate.stage_index,
                    stage: candidate.stage.as_ref(),
                },
            ),
        };
        let (record, identity) = load_graphics_record(path)?;
        if identity != expected_record {
            return Ok(None);
        }
        let Some((job, key, _)) =
            executor.rebuild_graphics_recipe(root, record, Some(alternative))?
        else {
            return Ok(None);
        };
        if let Self::Fetch(candidate) = self {
            // A selection projection never replaces normal key construction.
            if key != candidate.key {
                eprintln!(
                    "nvn: vertex family candidate unavailable target={} reason=current-key-changed; ordinary live dependency retained",
                    families::hex(&candidate.source),
                );
                return Ok(None);
            }
        }
        Ok(Some((job, key)))
    }
}
