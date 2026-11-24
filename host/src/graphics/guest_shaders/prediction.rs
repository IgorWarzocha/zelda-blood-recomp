//! Revisit exact observed executable declarations when the game supplies their
//! original immutable source. No resource operand or guest order is predicted.
use super::{artifact_flights, startup::ShaderCaps, *};
use platform::memory::CompilationPermit;
use std::{
    collections::HashSet,
    fs::File,
    io::Read,
    path::PathBuf,
    sync::{Mutex, OnceLock, Weak, atomic::AtomicBool, mpsc},
    thread::JoinHandle,
};

const ROSTER: &str = "observed-shader-roster.tsv";
const LIMIT: usize = 4096;
const MAX_BYTES: usize = LIMIT * 140;
const QUEUE: usize = 96;

#[derive(Clone, Copy, Eq, PartialEq)]
enum Recipe {
    Compute(u64),
    Graphics([u8; 32]),
}

type Index = HashMap<[u8; 32], Vec<Recipe>>;

fn digest(value: &str) -> Result<[u8; 32], &'static str> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err("observed shader identity");
    }
    Ok(std::array::from_fn(|at| {
        u8::from_str_radix(&value[at * 2..at * 2 + 2], 16).expect("checked hex")
    }))
}

fn roster(path: &Path) -> Result<Index, Box<dyn std::error::Error>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        return Err("observed shader roster exceeds byte limit".into());
    }
    let mut index = Index::new();
    for (at, line) in std::str::from_utf8(&bytes)?.lines().enumerate() {
        if at == LIMIT {
            return Err("observed shader roster exceeds entry limit".into());
        }
        let (source, row) = line
            .split_once('\t')
            .ok_or("missing observed shader source")?;
        let (kind, name) = row
            .split_once('\t')
            .ok_or("missing observed shader recipe")?;
        let recipe = match kind {
            "compute" => {
                let number = name
                    .strip_suffix(".compute")
                    .ok_or("compute recipe extension")?;
                if number.len() != 16
                    || !number
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                {
                    return Err("compute recipe identity".into());
                }
                Recipe::Compute(u64::from_str_radix(number, 16)?)
            }
            "graphics" => Recipe::Graphics(digest(name)?),
            _ => return Err("observed shader recipe kind".into()),
        };
        let rows = index.entry(digest(source)?).or_default();
        if !rows.contains(&recipe) {
            rows.push(recipe);
        }
    }
    Ok(index)
}

impl Recipe {
    fn exact(self, root: &Path, source: &n::Source) -> Result<n::Specialization, String> {
        let (identity, spec) = match self {
            Self::Compute(key) => {
                let file = root
                    .join("native-direct")
                    .join(format!("{key:016x}.compute"));
                let recipe = shader::compute_requests::load(&file)?;
                if shader::compute_requests::fingerprint(&recipe.payload) != key {
                    return Err("observed compute key does not name the record".into());
                }
                (recipe.identity, recipe.spec)
            }
            Self::Graphics(key) => {
                let recipe = n::GraphicsRequest::load(root, key)?;
                (recipe.source_identity(), recipe.specialization)
            }
        };
        if identity != source.identity() {
            return Err("observed declaration does not belong to installed source".into());
        }
        Ok(spec)
    }
}

struct Inbox {
    source_ids: OnceLock<HashSet<[u8; 32]>>,
    intake: Mutex<Intake>,
}

struct Intake {
    sent: HashSet<[u8; 32]>,
    tx: Option<mpsc::SyncSender<Arc<n::Source>>>,
}

#[derive(Clone, Default)]
pub(in crate::graphics) struct Nomination(Weak<Inbox>);

impl Nomination {
    pub fn source(&self, source: &Arc<n::Source>) {
        let Some(inbox) = self.0.upgrade() else {
            return;
        };
        let key = source.identity();
        if !inbox
            .source_ids
            .get()
            .is_some_and(|index| index.contains(&key))
        {
            return;
        }
        let Ok(mut intake) = inbox.intake.try_lock() else {
            return;
        };
        if !intake.sent.contains(&key)
            && intake
                .tx
                .as_ref()
                .is_some_and(|tx| tx.try_send(Arc::clone(source)).is_ok())
        {
            intake.sent.insert(key);
        }
    }
}

pub(super) struct Worker {
    inbox: Arc<Inbox>,
    thread: Option<JoinHandle<()>>,
    cancelled: Arc<n::OptimizerCancellation>,
}

impl Worker {
    pub fn start(
        root: PathBuf,
        caps: ShaderCaps,
        mut compiler: n::Compiler,
        flights: Arc<artifact_flights::Flights>,
        cancelled: Arc<n::OptimizerCancellation>,
    ) -> std::io::Result<Option<Self>> {
        let path = root.join(ROSTER);
        if !path.try_exists()? || std::thread::available_parallelism().is_ok_and(|n| n.get() < 3) {
            return Ok(None);
        }
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let inbox = Arc::new(Inbox {
            source_ids: OnceLock::new(),
            intake: Mutex::new(Intake {
                sent: HashSet::new(),
                tx: Some(tx),
            }),
        });
        let worker = Arc::clone(&inbox);
        let stop = Arc::clone(&cancelled);
        let thread = std::thread::Builder::new().name("nvn-shader-lead".into()).spawn(move || {
            let index = match roster(&path) {
                Ok(index) => index,
                Err(error) => {
                    eprintln!("native.shader_lead declined: {error}");
                    return;
                }
            };
            eprintln!("native.shader_lead sources={} declarations={}", index.len(), index.values().map(Vec::len).sum::<usize>());
            worker.source_ids.get_or_init(|| index.keys().copied().collect());
            let mut counts = [0usize; 5];
            while let Ok(source) = rx.recv() {
                if stop.stopped() {
                    break;
                }
                if let Some(recipes) = index.get(&source.identity()) {
                    for recipe in recipes {
                        if stop.stopped() {
                            break;
                        }
                        counts[prepare(&root, caps, &mut compiler, &flights, &stop, &source, *recipe)] += 1;
                    }
                }
            }
            let [cached, joined, built, pressure, declined] = counts;
            eprintln!("native.shader_lead done cached={cached} existing_flight={joined} built={built} pressure={pressure} declined={declined}");
        })?;
        Ok(Some(Self {
            inbox,
            thread: Some(thread),
            cancelled,
        }))
    }

    pub fn nomination(&self) -> Nomination {
        Nomination(Arc::downgrade(&self.inbox))
    }

    pub fn close(&self) {
        self.inbox.intake.lock().unwrap().tx.take();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancelled.stop();
        self.close();
        if self.thread.take().unwrap().join().is_err() {
            eprintln!("observed native shader prediction lane panicked");
        }
    }
}

fn prepare(
    root: &Path,
    caps: ShaderCaps,
    compiler: &mut n::Compiler,
    flights: &artifact_flights::Flights,
    cancelled: &Arc<n::OptimizerCancellation>,
    source: &Arc<n::Source>,
    recipe: Recipe,
) -> usize {
    static NO_WAIT: AtomicBool = AtomicBool::new(false);
    let Ok(spec) = recipe
        .exact(root, source)
        .map_err(fault)
        .and_then(|spec| caps.specialize(source, spec))
    else {
        return 4;
    };
    let Ok(request) = n::ExecutableRequest::new(Arc::clone(source), spec) else {
        return 4;
    };
    if compiler
        .load_executable(&request)
        .is_ok_and(|hit| hit.is_some())
    {
        return 0;
    }
    let estimate = CompilationPermit::cold_initial_estimate(n::cold_source_bytes(source));
    let Ok(permit) = CompilationPermit::try_acquire_isolated(estimate, &NO_WAIT) else {
        return 3;
    };
    if permit.bytes() < estimate || cancelled.stopped() {
        return 3;
    }
    let (_flight, producer) = flights.claim_prediction(&request);
    let Some(producer) = producer else { return 1 };
    let result = compiler
        .compile_executable_with_cancel(&request, cancelled)
        .map(|(receipt, artifact)| artifact_flights::Compiled::new(receipt, artifact))
        .map_err(|error| {
            fault(format!(
                "native Ampere source={:02x?}: {error}",
                source.identity()
            ))
        });
    let outcome = if result.is_ok() { 2 } else { 4 };
    if result.is_ok() {
        eprintln!(
            "native.shader_lead ready key={}",
            startup::hex(request.identity())
        );
    }
    producer.publish(result);
    outcome
}
