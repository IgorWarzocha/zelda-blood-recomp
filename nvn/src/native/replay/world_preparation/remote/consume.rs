//! Admit completed CPU artifacts to the ordinary bounded desktop driver stream.
use super::*;
use crate::native::replay::preparation::SourceProgress;

impl Session {
    pub(in crate::native::replay::world_preparation) fn consume(
        mut self,
        executor: &mut Executor,
        root: &Path,
        digests: &[[u8; 32]],
        recipes: &[native_shader::recipes::Recipe],
    ) -> Result<(), Error> {
        let inventory = self
            .inventory
            .as_ref()
            .ok_or_else(|| failure("inventory not received"))?;
        let work = work_identity(root, digests, recipes)?;
        check_work(
            inventory,
            &work,
            digests.len(),
            recipes.len(),
            self.optimize,
        )?;
        let total = digests
            .len()
            .checked_add(recipes.len())
            .ok_or(Error::Argument)?;
        let mut seen = vec![false; total];
        let mut progress = SourceProgress {
            total: digests.len(),
            typed_total: recipes.len(),
            ..Default::default()
        };
        let (mut processed, mut artifacts, mut typed, mut unavailable) = (0, 0, 0, 0);
        let target = CpuPreparationTarget::from(executor.gpu.native_capabilities());
        let mut compiler = executor.native_compiler.fork_worker();
        let mut driver = install::Session::begin(executor)?;
        self.acknowledge(0)?;
        loop {
            self.check_failure()?;
            if let Some(line) = self.next_line()? {
                let event = Event::parse(&line)?;
                if event.sequence != processed || event.index >= total || seen[event.index] {
                    return Err(failure(
                        "out-of-order sequence or duplicate/invalid work index",
                    ));
                }
                let recipe = recipes.get(event.index);
                let digest = recipe.map_or_else(
                    || digests[event.index - recipes.len()],
                    |recipe| recipe.identity,
                );
                if event.source != hex(&digest) {
                    return Err(failure("arrival source differs from indexed work"));
                }
                match event.outcome {
                    "compute" => {
                        let variant = load_variant(
                            &mut compiler,
                            executor.native_fault_source,
                            root,
                            recipe,
                            &digest,
                            target,
                        )
                        .map_err(|error| {
                            error.context(format!(
                                "remote preparation sequence={} job={} source={} fingerprint={}",
                                event.sequence, event.index, event.source, event.fingerprint
                            ))
                        })?;
                        if event.fingerprint != hex(&variant.artifact.fingerprint)
                            || event.detail != "-"
                        {
                            return Err(failure("arrival fingerprint or compute detail mismatch"));
                        }
                        driver.submit(executor, variant)?;
                        artifacts += 1;
                    }
                    "typed"
                        if recipe.is_none() && event.fingerprint == "-" && event.detail == "-" =>
                    {
                        typed += 1;
                    }
                    "unavailable" if recipe.is_none() && event.fingerprint == "-" => {
                        let detail = decode_detail(event.detail)?;
                        unavailable += 1;
                        eprintln!(
                            "nvn: server native archive compiler coverage missing digest={} detail={detail}; live use remains an explicit error",
                            event.source
                        );
                    }
                    _ => return Err(failure("invalid outcome for preparation job")),
                }
                seen[event.index] = true;
                processed += 1;
                if recipe.is_some() {
                    progress.typed_done += 1;
                } else {
                    progress.examined += 1;
                }
                self.acknowledge(processed)?;
                driver.poll(executor)?;
                executor.source_preparation_progress(progress)?;
                continue;
            }
            driver.poll(executor)?;
            executor.source_preparation_progress(progress)?;
            if let Some(done) = self.header("done.tsv")? {
                check_work(&done, &work, digests.len(), recipes.len(), self.optimize)?;
                if processed != total
                    || !self.pending.is_empty()
                    || number(&done, "events")? != processed
                    || number(&done, "artifacts")? != artifacts
                    || number(&done, "typed")? != typed
                    || number(&done, "unavailable")? != unavailable
                {
                    return Err(failure(
                        "terminal counts do not match the exact consumed job set",
                    ));
                }
                let installed = driver.finish(executor)?;
                self.completed = true;
                eprintln!(
                    "nvn: server CPU preparation consumed events={processed} compute_artifacts={artifacts} typed={typed} unavailable={unavailable} desktop_native_pipelines_installed={installed}; no local CPU compilation, guest roots restored or gameplay acceptance"
                );
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn acknowledge(&self, processed: usize) -> Result<(), Error> {
        self.atomic("ack", format!("{processed}\n").as_bytes())
    }
}

struct Event<'a> {
    sequence: usize,
    index: usize,
    source: &'a str,
    outcome: &'a str,
    fingerprint: &'a str,
    detail: &'a str,
}

impl<'a> Event<'a> {
    fn parse(line: &'a str) -> Result<Self, Error> {
        let fields: Vec<_> = line.split('\t').collect();
        if fields.len() != 6 {
            return Err(failure("arrival must contain exactly six TSV fields"));
        }
        let number = |value: &str| {
            value
                .parse()
                .map_err(|_| failure("invalid event sequence/index"))
        };
        Ok(Self {
            sequence: number(fields[0])?,
            index: number(fields[1])?,
            source: fields[2],
            outcome: fields[3],
            fingerprint: fields[4],
            detail: fields[5],
        })
    }
}

fn check_work(
    header: &Header,
    work: &str,
    sources: usize,
    recipes: usize,
    optimize: bool,
) -> Result<(), Error> {
    check_identity(header, optimize)?;
    if field(header, "work")? != work
        || number(header, "sources")? != sources
        || number(header, "recipes")? != recipes
    {
        return Err(failure(
            "published inputs differ from server work identity/counts",
        ));
    }
    Ok(())
}

fn load_variant(
    compiler: &mut n::Compiler,
    fault_source: Option<[u8; 32]>,
    root: &Path,
    recipe: Option<&native_shader::recipes::Recipe>,
    digest: &[u8; 32],
    target: CpuPreparationTarget,
) -> Result<ComputeVariant, Error> {
    let (source, spec) = if let Some(recipe) = recipe {
        variants::inputs(root, recipe, target, fault_source).map_err(failure)?
    } else {
        (
            n::Source::load_original(root, digest).map_err(failure)?,
            target.source_specialization(),
        )
    };
    let artifact = compiler
        .load_prepared(&source, &spec)
        .map_err(failure)?
        .ok_or_else(|| {
            failure("announced prepared artifact is absent; local compilation is forbidden")
        })?;
    if artifact.stage != n::Stage::Compute {
        return Err(failure("prepared compute job names another shader stage"));
    }
    Ok(variants::product(&source, &spec, artifact))
}

fn decode_detail(value: &str) -> Result<String, Error> {
    if value == "-" || value.len() % 2 != 0 {
        return Err(failure("missing/invalid unavailable diagnostic"));
    }
    let bytes: Result<Vec<_>, _> = value
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let text = std::str::from_utf8(pair).map_err(|_| failure("invalid hex diagnostic"))?;
            u8::from_str_radix(text, 16).map_err(|_| failure("invalid hex diagnostic"))
        })
        .collect();
    String::from_utf8(bytes?).map_err(|_| failure("diagnostic is not UTF-8"))
}
