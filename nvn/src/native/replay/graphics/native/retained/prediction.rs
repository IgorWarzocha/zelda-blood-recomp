//! Startup speculation is bounded independently of exact observed preparations.
use super::*;
use std::time::{Duration, Instant};

const BUDGET: Duration = Duration::from_secs(30);

impl Executor {
    pub(super) fn prepare_graphics_families(
        &mut self,
        root: &Path,
        families: families::Families,
    ) -> Result<(), Error> {
        match self.prepare_graphics_family_candidates(root, families) {
            Err(Error::Renderer(error)) if prediction_rejection(error) => {
                // The speculative session has dropped, drained and joined. Exact
                // observations were already installed by its separate predecessor.
                eprintln!(
                    "nvn: vertex family unavailable error={error:?}; speculative phase stopped, exact installed pipelines retained and ordinary live dependency preserved"
                );
                Ok(())
            }
            result => result,
        }
    }

    fn prepare_graphics_family_candidates(
        &mut self,
        root: &Path,
        families: families::Families,
    ) -> Result<(), Error> {
        let candidates = families.select(|key| self.native_pipelines.contains_key(key));
        let total = candidates.len();
        if total == 0 {
            return Ok(());
        }
        for (index, candidate) in candidates.iter().enumerate() {
            eprintln!(
                "nvn: vertex family candidate index={index} target={} donor={} distinct_stage_pairs={} pending_only={} attributes={:?}; target stages/fixed/attachment/shading state retained, not installed",
                families::hex(&candidate.source),
                families::hex(&candidate.donor),
                candidate.support,
                candidate.pending_only,
                candidate.fetch.attributes,
            );
        }
        // One outstanding candidate bounds speculation behind an opaque driver
        // call. Exact retained recipes have already finished and joined.
        let mut driver = self
            .gpu
            .begin_native_pipeline_variants::<Job>()
            .map_err(Error::Renderer)?;
        let started = Instant::now();
        let mut installed = 0;
        let mut submitted = 0;
        let mut unavailable = 0;
        let mut budget_ended = false;
        for candidate in candidates {
            if started.elapsed() >= BUDGET {
                budget_ended = true;
                break;
            }
            let (record, source) = load_graphics_record(&candidate.path)?;
            if source != candidate.source {
                unavailable += 1;
                continue;
            }
            let Some((job, key, _)) =
                self.rebuild_graphics_recipe(root, record, Some(&candidate.fetch))?
            else {
                unavailable += 1;
                continue;
            };
            // The selection key is only a dedup projection. Current ordinary
            // construction must derive exactly that key before real creation.
            if key != candidate.key {
                eprintln!(
                    "nvn: vertex family candidate unavailable target={} reason=current-key-changed; ordinary live dependency retained",
                    families::hex(&candidate.source),
                );
                unavailable += 1;
                continue;
            }
            if self.native_pipelines.contains_key(&key) {
                continue;
            }
            if started.elapsed() >= BUDGET {
                budget_ended = true;
                break;
            }
            let id = job.recipe.id;
            let words: usize = job.recipe.stages.iter().map(|s| s.spirv.len()).sum();
            let admitted_before = driver.progress().admitted;
            if driver.try_submit(job).map_err(Error::Renderer)?.is_some() {
                return Err(Error::Argument.context("single vertex family queue was full"));
            }
            submitted += 1;
            eprintln!(
                "nvn: vertex family QUEUED id={id} target={} donor={} words={words}; ordinary exact key awaits owner installation",
                families::hex(&candidate.source),
                families::hex(&candidate.donor),
            );

            let mut ready = false;
            while !ready {
                driver
                    .wait_ready(
                        &mut self.gpu,
                        Duration::from_millis(50),
                        |_, completed, _, _| {
                            self.native_pipelines.insert(key.clone(), completed);
                            self.native_pipeline_counts[1] += 1;
                            installed += 1;
                            ready = true;
                            true
                        },
                    )
                    .map_err(Error::Renderer)?;
                if ready {
                    break;
                }
                if started.elapsed() >= BUDGET && driver.progress().admitted == admitted_before {
                    // Drop cancels queued/admission work and joins any raced
                    // native call with its original whole-call credits intact.
                    eprintln!(
                        "nvn: vertex family budget reached id={id} owner_installed={installed} submitted={submitted} selected={total}; unadmitted candidate cancelled, no key published, raced native call still joined"
                    );
                    drop(driver);
                    return Ok(());
                }
                self.preparation_progress("VERTEX LAYOUTS", installed, total)?;
            }
            eprintln!(
                "nvn: vertex family owner installed id={id} target={} donor={}; exact native key now available, no guest resource or execution readiness",
                families::hex(&candidate.source),
                families::hex(&candidate.donor),
            );
        }
        driver
            .finish(&mut self.gpu, |_, _, _, _| true)
            .map_err(Error::Renderer)?;
        eprintln!(
            "nvn: vertex family preparation selected={total} submitted={submitted} owner_installed={installed} unavailable={unavailable} budget_ms={} budget_ended={budget_ended} elapsed_ms={} outstanding_limit=1; deadline limits new admissions, admitted native calls keep credits through return",
            BUDGET.as_millis(),
            started.elapsed().as_millis(),
        );
        Ok(())
    }
}

// Keep declines explicit, matching the renderer's optional pipeline rejection
// classes. Device loss/fault/reset, shutdown, phase errors, memory admission
// failure and compiler panic remain fatal; arbitrary driver errors do not pass.
fn prediction_rejection(error: vk::Error) -> bool {
    match error {
        vk::Error::PipelineCompileRequired
        | vk::Error::Pipeline
        | vk::Error::Shader
        | vk::Error::Unsupported => true,
        vk::Error::PipelineCreate { result } => matches!(
            v::Result::from_raw(result),
            v::Result::ERROR_OUT_OF_HOST_MEMORY
                | v::Result::ERROR_OUT_OF_DEVICE_MEMORY
                | v::Result::ERROR_INVALID_SHADER_NV
                | v::Result::PIPELINE_COMPILE_REQUIRED
                | v::Result::ERROR_INVALID_OPAQUE_CAPTURE_ADDRESS
        ),
        _ => false,
    }
}
