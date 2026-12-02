//! A bounded selection of observed exact requests, projected once into work owners.
use super::graphics;
use crate::*;
use receipt::{Compiled, Owner, Plan, Product, State};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::{Read, Write},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
};
mod archive;
pub(super) mod receipt;
pub(crate) use archive::plan_archive;

const SELECTION_LIMIT: usize = 4096;
const BATCH_LIMIT: usize = 512;
const SOURCE_BYTES: usize = 32 * 1024 * 1024;
const BATCH_ROW_BYTES: usize = 2 * super::candidates::selected::MAX_PAYLOAD + 256;

#[derive(Default)]
struct Inputs {
    retained: VecDeque<([u8; 32], Arc<n::Source>, usize)>,
    charged: usize,
}

impl Inputs {
    fn source(&mut self, root: &Path, identity: [u8; 32]) -> Result<Arc<n::Source>, Error> {
        if let Some(slot) = self
            .retained
            .iter()
            .position(|(key, _, _)| *key == identity)
        {
            let entry = self.retained.remove(slot).expect("source slot present");
            let source = Arc::clone(&entry.1);
            self.retained.push_back(entry);
            return Ok(source);
        }
        let source = n::Source::load_shared_native(root, &identity)?;
        let cost = n::cold_source_bytes(&source)
            .saturating_add(source.control().len())
            .saturating_add(source.task().map_or(0, |task| task.control().len()));
        if cost <= SOURCE_BYTES {
            while self.retained.len() >= 64 || self.charged + cost > SOURCE_BYTES {
                self.charged -= self.retained.pop_front().expect("charged source").2;
            }
            self.charged += cost;
            self.retained
                .push_back((identity, Arc::clone(&source), cost));
        }
        Ok(source)
    }
}

#[derive(Clone, Copy)]
enum Kind<'a> {
    Graphics(&'a str),
    Compute(&'a str),
    Original(&'a str),
}

impl<'a> Kind<'a> {
    fn parse(kind: &str, key: &'a str) -> Result<Self, Error> {
        let hex = |value: &str| {
            value
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        };
        match kind {
            "graphics" if key.len() == 64 && hex(key) => Ok(Self::Graphics(key)),
            "original" if key.len() == 64 && hex(key) => Ok(Self::Original(key)),
            "compute"
                if key
                    .strip_suffix(".compute")
                    .is_some_and(|s| s.len() == 16 && hex(s)) =>
            {
                Ok(Self::Compute(key))
            }
            _ => Err("invalid selected graphics key or compute recipe name".into()),
        }
    }

    fn inputs(
        self,
        root: &Path,
        target: CpuPreparationTarget,
        device: graphics::Device,
        inputs: &mut Inputs,
    ) -> Result<(Input, Arc<n::Source>, n::Specialization), Error> {
        match self {
            Self::Original(_) => Err("archive source requires archive qualification".into()),
            Self::Graphics(key) => {
                let request = n::GraphicsRequest::load(root, decode(key)?)?;
                let source = inputs.source(root, request.source_identity())?;
                let spec = graphics::project(&source, &request, target, device)?;
                Ok((Input::Graphics(request), source, spec))
            }
            Self::Compute(key) => {
                let file = PathBuf::from("native-direct").join(key);
                let recipe = recipes::load(root, Some(&[file]))?
                    .pop()
                    .ok_or("selected compute recipe missing")?;
                let source = inputs.source(root, recipe.identity)?;
                let spec = recipe.project(&source, target)?;
                Ok((Input::Compute(recipe), source, spec))
            }
        }
    }

    fn path(self) -> String {
        match self {
            Self::Graphics(key) => format!("native-graphics-requests/{key}.request"),
            Self::Compute(key) => format!("native-direct/{key}"),
            Self::Original(key) => format!("originals/{key}.source"),
        }
    }
}

enum Input {
    Graphics(n::GraphicsRequest),
    Compute(Recipe),
}

pub(super) fn decode(key: &str) -> Result<[u8; 32], Error> {
    if key.len() != 64 || !key.is_ascii() {
        return Err("invalid selected shader identity".into());
    }
    let mut identity = [0; 32];
    for (index, byte) in identity.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&key[2 * index..2 * index + 2], 16)
            .map_err(|_| "invalid selected shader identity")?;
    }
    Ok(identity)
}

fn manifest(path: &Path, limit: usize, row_bytes: usize) -> Result<Vec<String>, Error> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let extent = (limit * row_bytes) as u64;
    let mut text = String::new();
    file.take(extent + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > extent {
        return Err("selected shader manifest exceeds its byte bound".into());
    }
    let lines = text.lines().map(str::to_owned).collect::<Vec<_>>();
    if lines.is_empty() || lines.len() > limit || lines.iter().any(|line| line.len() > row_bytes) {
        return Err("selected shader manifest has an invalid entry count".into());
    }
    Ok(lines)
}

pub(super) fn product(
    compiler: &mut n::Compiler,
    source: &n::Source,
    spec: &n::Specialization,
    fingerprint: &[u8; 32],
) -> Result<Product, Error> {
    let files = compiler
        .prepared_files(source, spec)
        .map_err(|e| e.to_string())?;
    Ok(Product {
        fingerprint: hex(fingerprint),
        files: receipt::files(files)?,
    })
}

fn plan(
    root: &Path,
    lines: &[String],
    target: CpuPreparationTarget,
    device: graphics::Device,
    output: &mut dyn Write,
) -> Result<(), Error> {
    let mut compiler = n::Compiler::default();
    compiler.set_directory(root);
    let mut input_paths = HashMap::new();
    let mut inputs = Inputs::default();
    let mut requests = HashSet::new();
    let mut owners = HashSet::new();
    for (index, line) in lines.iter().enumerate() {
        let (kind, key) = line
            .split_once('\t')
            .ok_or("selected input requires kind and key")?;
        let kind = Kind::parse(kind, key)?;
        if !requests.insert(line.as_str()) {
            return Err("duplicate exact shader selection".into());
        }
        let mut plan_retained = || -> Result<_, Error> {
            let (_, source, spec) = kind.inputs(root, target, device, &mut inputs)?;
            let canonical = n::compilation_identity(&source, &spec).map_err(|e| e.to_string())?;
            let source_id = source.identity();
            let owner = Owner {
                canonical: hex(&canonical),
                source: hex(&source_id),
            };
            if owners.contains(&canonical) {
                return Ok((owner, State::Alias));
            }
            let detail = if let Some(artifact) = compiler
                .load_prepared(&source, &spec)
                .map_err(|e| e.to_string())?
            {
                State::Warm(product(
                    &mut compiler,
                    &source,
                    &spec,
                    &artifact.fingerprint,
                )?)
            } else {
                let paths = match input_paths.entry(source_id) {
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let paths = n::Source::native_files(root, &source_id)?;
                        if paths.len() > 32 {
                            return Err(
                                "native source dependency count exceeds packet bound".into()
                            );
                        }
                        entry.insert(paths)
                    }
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                };
                let mut files = vec![kind.path()];
                for path in paths {
                    files.push(
                        path.to_str()
                            .ok_or("unsupported native source path")?
                            .into(),
                    );
                }
                State::Cold { inputs: files }
            };
            owners.insert(canonical);
            Ok((owner, detail))
        };
        let result = match kind {
            Kind::Original(key) => archive::admit(root, decode(key)?, target, &mut compiler),
            _ => plan_retained(),
        };
        let (owner, state) = match result {
            Ok((owner, state)) => (Some(owner), state),
            Err(detail) => (None, State::Unavailable { detail }),
        };
        receipt::write(
            output,
            &Plan {
                index,
                request: None,
                archive_stage: None,
                owner,
                candidate: None,
                state,
            },
        )?;
    }
    Ok(())
}

fn compile(
    root: &Path,
    lines: &[String],
    target: CpuPreparationTarget,
    device: graphics::Device,
    output: &mut dyn Write,
) -> Result<(), Error> {
    #[derive(Clone, Copy)]
    enum Batch<'a> {
        Request(Kind<'a>),
        Candidate(&'a str, &'a str, &'a str),
    }
    let mut jobs = Vec::new();
    let mut seen = HashSet::new();
    for line in lines {
        let (canonical, entry) = match line.split('\t').collect::<Vec<_>>()[..] {
            [canonical, kind, key] => (canonical, Batch::Request(Kind::parse(kind, key)?)),
            [canonical, "candidate", source, digest, payload] => {
                (canonical, Batch::Candidate(source, digest, payload))
            }
            _ => return Err("invalid canonical shader batch record".into()),
        };
        let canonical = decode(canonical)?;
        if !seen.insert(canonical) {
            return Err("duplicate canonical shader in batch".into());
        }
        jobs.push((canonical, entry));
    }
    let cpus = std::thread::available_parallelism().map_or(1, usize::from);
    let workers = cpus.clamp(1, 32).min(jobs.len());
    let cancel = AtomicBool::new(false);
    let next = AtomicUsize::new(0);
    let claims = isolated::RecipeClaims::default();
    std::thread::scope(|scope| {
        let (tx, rx) = mpsc::sync_channel(workers);
        for _ in 0..workers {
            let (tx, jobs, next, cancel, claims) = (tx.clone(), &jobs, &next, &cancel, &claims);
            scope.spawn(move || {
                let mut compiler = n::Compiler::default();
                compiler.set_directory(root);
                let mut compiler = compiler.fork_worker();
                let mut inputs = Inputs::default();
                while !cancel.load(Ordering::Acquire) {
                    let Some(&(canonical, entry)) = jobs.get(next.fetch_add(1, Ordering::Relaxed))
                    else {
                        break;
                    };
                    let result = (|| -> Result<_, Error> {
                        let kind = match entry {
                            Batch::Request(kind) => kind,
                            Batch::Candidate(source, digest, payload) => {
                                return super::candidates::selected::compile(
                                    root,
                                    source,
                                    digest,
                                    payload,
                                    canonical,
                                    target,
                                    device,
                                    &mut compiler,
                                    cancel,
                                );
                            }
                        };
                        if let Kind::Original(key) = kind {
                            return archive::compile(
                                root,
                                decode(key)?,
                                canonical,
                                target,
                                &mut compiler,
                                cancel,
                            );
                        }
                        let (input, source, spec) =
                            kind.inputs(root, target, device, &mut inputs)?;
                        if n::compilation_identity(&source, &spec).map_err(|e| e.to_string())?
                            != canonical
                        {
                            return Err("packet differs from canonical admission identity".into());
                        }
                        let artifact = match input {
                            Input::Graphics(request) => {
                                isolated::graphics(
                                    root,
                                    &request,
                                    source.fork_inputs(),
                                    spec.clone(),
                                    target,
                                    &mut compiler,
                                    cancel,
                                )?;
                                compiler
                                    .load_prepared(&source, &spec)
                                    .map_err(|e| e.to_string())?
                                    .ok_or("selected graphics job returned without an artifact")?
                            }
                            Input::Compute(recipe) => isolated::recipe(
                                root,
                                &recipe,
                                target,
                                &mut compiler,
                                cancel,
                                claims,
                            )?,
                        };
                        product(&mut compiler, &source, &spec, &artifact.fingerprint)
                            .map(State::Ready)
                    })();
                    if tx.send((canonical, result)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        for (canonical, result) in &rx {
            let row = Compiled {
                canonical: hex(&canonical),
                state: result.unwrap_or_else(|detail| State::Unavailable { detail }),
            };
            if let Err(error) = receipt::write(output, &row) {
                cancel.store(true, Ordering::Release);
                drop(rx);
                return Err(error);
            }
        }
        Ok(())
    })
}

pub(crate) fn run(
    mode: &str,
    root: &Path,
    path: &Path,
    target: CpuPreparationTarget,
    device: graphics::Device,
) -> Result<(), Error> {
    let planning = mode == "--plan-selected";
    let rows = manifest(
        path,
        if planning {
            SELECTION_LIMIT
        } else {
            BATCH_LIMIT
        },
        if planning { 192 } else { BATCH_ROW_BYTES },
    )?;
    let mut output = std::io::BufWriter::new(std::io::stdout().lock());
    if planning {
        plan(root, &rows, target, device, &mut output)
    } else {
        compile(root, &rows, target, device, &mut output)
    }
}
