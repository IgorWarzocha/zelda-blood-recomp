//! Startup hypotheses share bounded optional driver ownership, never live proofs.
use super::*;
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};
mod candidate;
mod counts;

const BUDGET: Duration = Duration::from_secs(30);

enum Candidate {
    Fetch(families::Candidate),
    Image(image_projection::Candidate),
}

impl Executor {
    pub(super) fn prepare_graphics_families(
        &mut self,
        root: &Path,
        families: families::Families,
    ) -> Result<(), Error> {
        let candidates = families.select(|key| self.programs.pipelines.contains_key(key));
        self.prepare_prediction_candidates(
            root,
            "vertex family",
            "VERTEX LAYOUTS",
            candidates.into_iter().map(Candidate::Fetch).collect(),
            families::CANDIDATE_LIMIT,
        )
    }

    pub(super) fn prepare_graphics_image_projections(
        &mut self,
        root: &Path,
        observed: image_projection::Observed,
    ) -> Result<(), Error> {
        let candidates = observed.resolve(self, root)?;
        self.prepare_prediction_candidates(
            root,
            "image pipeline projection",
            "IMAGE PIPELINES",
            candidates.into_iter().map(Candidate::Image).collect(),
            image_projection::SUBMISSION_LIMIT,
        )
    }

    fn prepare_prediction_candidates(
        &mut self,
        root: &Path,
        label: &'static str,
        caption: &'static str,
        candidates: Vec<Candidate>,
        limit: usize,
    ) -> Result<(), Error> {
        let started = Instant::now();
        let total = candidates.len();
        let mut counts = counts::Counts {
            stop: "complete",
            ..Default::default()
        };
        let result = self.run_prediction_candidates(
            root,
            label,
            caption,
            candidates,
            limit,
            started,
            &mut counts,
        );
        if result.is_err() {
            counts.stop = "error";
        }
        // The session has returned or dropped: no child/call is abandoned.
        counts.report(label, total, limit, started);
        match result {
            Err(Error::Renderer(error)) if prediction_rejection(error) => {
                eprintln!(
                    "nvn: {label} unavailable error={error:?}; speculative phase stopped, exact installed pipelines retained and ordinary live dependency preserved"
                );
                Ok(())
            }
            result => result,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_prediction_candidates(
        &mut self,
        root: &Path,
        label: &'static str,
        caption: &'static str,
        candidates: Vec<Candidate>,
        limit: usize,
        started: Instant,
        counts: &mut counts::Counts,
    ) -> Result<(), Error> {
        let total = candidates.len();
        if total == 0 {
            return Ok(());
        }
        for (index, candidate) in candidates.iter().enumerate() {
            eprintln!(
                "nvn: {label} candidate index={index} {}; generated=true product_checked=false installation_checked=false, observed fixed/fetch/attachment/shading state retained",
                candidate.description(),
            );
        }
        let mut driver = self
            .gpu
            .begin_native_pipeline_variants::<Job>()
            .map_err(Error::Renderer)?;
        let mut checked_keys = HashSet::new();
        for candidate in candidates {
            if started.elapsed() >= BUDGET {
                counts.stop = "deadline";
                break;
            }
            if counts.submitted == limit {
                counts.stop = "quota";
                break;
            }
            counts.attempted += 1;
            let description = candidate.description();
            let Some((job, key)) = candidate.rebuild(self, root)? else {
                counts.unavailable += 1;
                eprintln!(
                    "nvn: {label} unavailable {description}; current exact product/key unavailable, live dependency retained"
                );
                continue;
            };
            counts.products_checked += 1;
            if self.programs.pipelines.contains_key(&key) {
                counts.already_installed += 1;
                eprintln!("nvn: {label} checked {description}; exact key already owner-installed");
                continue;
            }
            if !checked_keys.insert(key.clone()) {
                counts.duplicate_keys += 1;
                continue;
            }
            if started.elapsed() >= BUDGET {
                counts.stop = "deadline-after-product-check";
                counts.checked_unsubmitted += 1;
                break;
            }
            let id = job.recipe.id;
            let words: usize = job
                .recipe
                .stages
                .iter()
                .map(|stage| stage.spirv.len())
                .sum();
            let admitted_before = driver.progress().admitted;
            if driver.try_submit(job).map_err(Error::Renderer)?.is_some() {
                return Err(Error::Argument.context("single speculative pipeline queue was full"));
            }
            counts.submitted += 1;
            eprintln!(
                "nvn: {label} QUEUED id={id} {description} words={words}; ordinary exact key awaits owner installation"
            );
            let mut ready = false;
            while !ready {
                let result = driver.wait_ready(
                    &mut self.gpu,
                    Duration::from_millis(50),
                    |_, completed, _, _| {
                        self.programs.pipelines.insert(key.clone(), completed);
                        self.native_pipeline_counts[1] += 1;
                        counts.installed += 1;
                        ready = true;
                        true
                    },
                );
                counts.admission_observed = driver.progress().admitted;
                result.map_err(Error::Renderer)?;
                if ready {
                    break;
                }
                if started.elapsed() >= BUDGET && counts.admission_observed == admitted_before {
                    counts.stop = "deadline-before-admission";
                    counts.cancelled_uninstalled += 1;
                    eprintln!(
                        "nvn: {label} budget reached id={id} {description}; unadmitted candidate cancelled, no key published, raced native call still joined"
                    );
                    drop(driver);
                    return Ok(());
                }
                self.preparation_progress(caption, counts.installed, total)?;
            }
            eprintln!(
                "nvn: {label} owner installed id={id} {description}; exact native key now available, no guest resource or execution readiness"
            );
        }
        driver
            .finish(&mut self.gpu, |_, _, _, _| true)
            .map_err(Error::Renderer)?;
        Ok(())
    }
}

// Match the renderer's explicit optional rejection classes. Device loss/fault,
// memory admission, compiler panic, lifecycle and unknown results stay fatal.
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
