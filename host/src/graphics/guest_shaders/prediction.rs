//! Prepare exact observed or resource-free declarations from original inputs.
//! No resource operand or guest order is predicted.
use super::{artifact_flights, startup::ShaderCaps, *};
use platform::{
    fast_hash::{FastHashMap, FastHashSet},
    memory::CompilationPermit,
};
use std::{
    collections::VecDeque,
    fs::File,
    io::Read,
    path::PathBuf,
    sync::{Mutex, OnceLock, Weak, atomic::AtomicBool, mpsc},
    thread::JoinHandle,
};
mod source_recipe {
    //! Resource-free executable declarations supplied by original source/install
    //! and sealed vertex input owners. Never type an unresolved image or sampler.
    use super::*;

    #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
    pub(super) enum SourceRecipe {
        Compute,
        Vertex { formats: [u8; 16], indirect: bool },
    }

    impl SourceRecipe {
        pub(super) fn exact(
            self,
            source: &n::Source,
            constant_binding_alignment: u64,
            canonical_vertex_inputs: bool,
        ) -> Option<n::Specialization> {
            let analysis = source.analysis().ok()?;
            if !analysis.images.is_empty() {
                return None;
            }
            let mut spec = n::Specialization::default();
            // The bank owner only observes a patch class, not launch word values.
            // Direct and indirect compute preserve the same C0 consumer policy.
            let launch = match (self, analysis.program.stage) {
                (Self::Compute, n::Stage::Compute) => Launch::ComputeIndirect,
                (Self::Vertex { formats, indirect }, n::Stage::Vertex) => {
                    if !canonical_vertex_inputs {
                        let mut interface = GraphicsInterface::default();
                        for (location, format) in formats.into_iter().enumerate() {
                            if format != 0 {
                                let format = crate::graphics::guest_commands::vertex_format(
                                    u32::from(format),
                                )
                                .ok()?;
                                interface.attribute(location as u32, format);
                            }
                        }
                        spec.inputs = interface.inputs;
                    }
                    if indirect {
                        Launch::GraphicsIndirect([0; 6])
                    } else {
                        Launch::Graphics([0; 6])
                    }
                }
                _ => return None,
            };
            let policy = banks::program::Program::new(&analysis).ok()?.policy;
            (spec.readonly_constant_banks, spec.qualified_constant_domain) =
                policy.project_aligned(launch, constant_binding_alignment);
            Some(spec)
        }
    }
}
use source_recipe::SourceRecipe;

const ROSTER: &str = "observed-shader-roster.tsv";
const LIMIT: usize = 4096;
const MAX_BYTES: usize = LIMIT * 140;
const QUEUE: usize = 96;

#[derive(Clone, Copy, Eq, PartialEq)]
enum Recipe {
    Compute(u64),
    Graphics([u8; 32]),
}

type Index = FastHashMap<[u8; 32], Vec<Recipe>>;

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
    let mut index = Index::default();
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
    source_ids: OnceLock<FastHashSet<[u8; 32]>>,
    canonical_vertex_inputs: bool,
    intake: Mutex<Intake>,
}

struct Intake {
    sent: FastHashSet<[u8; 32]>,
    recent: FastHashSet<Recent>,
    order: VecDeque<Recent>,
    tx: Option<mpsc::SyncSender<Hint>>,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Recent {
    Source([u8; 32], SourceRecipe),
    Fragment([u8; 32]),
}

enum Hint {
    Source(Arc<n::Source>, Option<SourceRecipe>),
    Fragment(Box<n::ExecutableRequest>),
}

impl Intake {
    fn send(&self, hint: Hint) -> bool {
        self.tx.as_ref().is_some_and(|tx| tx.try_send(hint).is_ok())
    }

    fn candidate(&mut self, key: Recent, hint: impl FnOnce() -> Hint) {
        if self.recent.contains(&key) || !self.send(hint()) {
            return;
        }
        if self.order.len() == LIMIT {
            let old = self.order.pop_front().unwrap();
            self.recent.remove(&old);
        }
        self.order.push_back(key);
        self.recent.insert(key);
    }
}

#[derive(Clone, Default)]
pub(in crate::graphics) struct Nomination(Weak<Inbox>);

impl Nomination {
    pub fn dispatch(&self, source: &Arc<n::Source>) {
        self.offer(source, Some(SourceRecipe::Compute));
    }

    pub fn vertex(&self, source: &Arc<n::Source>, attributes: [u32; 16], indirect: bool) {
        let Some(inbox) = self.0.upgrade() else {
            return;
        };
        let formats = if inbox.canonical_vertex_inputs {
            [0; 16]
        } else {
            attributes.map(|attr| attr as u8)
        };
        drop(inbox);
        self.offer(source, Some(SourceRecipe::Vertex { formats, indirect }));
    }

    pub fn source(&self, source: &Arc<n::Source>) {
        self.offer(source, None);
    }

    pub(super) fn fragment(&self, request: n::ExecutableRequest) {
        let Some(inbox) = self.0.upgrade() else {
            return;
        };
        let Ok(mut intake) = inbox.intake.try_lock() else {
            return;
        };
        intake.candidate(Recent::Fragment(request.identity()), || {
            Hint::Fragment(Box::new(request))
        });
    }

    pub(in crate::graphics) fn live(&self) -> bool {
        self.0.strong_count() != 0
    }

    fn offer(&self, source: &Arc<n::Source>, recipe: Option<SourceRecipe>) {
        let Some(inbox) = self.0.upgrade() else {
            return;
        };
        let identity = source.identity();
        let observed = inbox
            .source_ids
            .get()
            .is_some_and(|index| index.contains(&identity));
        if !observed && recipe.is_none() {
            return;
        }
        let Ok(mut intake) = inbox.intake.try_lock() else {
            return;
        };
        if observed
            && !intake.sent.contains(&identity)
            && intake.send(Hint::Source(source.clone(), None))
        {
            intake.sent.insert(identity);
        }
        let Some(recipe) = recipe else { return };
        intake.candidate(Recent::Source(identity, recipe), || {
            Hint::Source(source.clone(), Some(recipe))
        });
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
        caps: &nvn::GpuCaps,
        mut compiler: n::Compiler,
        flights: Arc<artifact_flights::Flights>,
        predictions: artifact_flights::Predictions,
        cancelled: Arc<n::OptimizerCancellation>,
    ) -> std::io::Result<Option<Self>> {
        let path = root.join(ROSTER);
        if std::thread::available_parallelism().is_ok_and(|n| n.get() < 3) {
            return Ok(None);
        }
        let constant_alignment = banks::ExecutableBankPolicy::binding_alignment(caps);
        let caps = ShaderCaps::from(caps);
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let inbox = Arc::new(Inbox {
            source_ids: OnceLock::new(),
            canonical_vertex_inputs: caps.canonical_vertex_inputs,
            intake: Mutex::new(Intake {
                sent: FastHashSet::default(),
                recent: FastHashSet::default(),
                order: VecDeque::new(),
                tx: Some(tx),
            }),
        });
        let worker = Arc::clone(&inbox);
        let stop = Arc::clone(&cancelled);
        let thread = std::thread::Builder::new().name("nvn-shader-lead".into()).spawn(move || {
            let index = match roster(&path) {
                Ok(index) => index,
                Err(error)
                    if error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
                {
                    Index::default()
                }
                Err(error) => {
                    eprintln!("native.shader_lead observed roster declined: {error}");
                    Index::default()
                }
            };
            eprintln!("native.shader_lead sources={} declarations={}", index.len(), index.values().map(Vec::len).sum::<usize>());
            worker.source_ids.get_or_init(|| index.keys().copied().collect());
            let mut observed = [0usize; 5];
            let mut exact = [0usize; 5];
            let mut fragments = [0usize; 5];
            while let Ok(hint) = rx.recv() {
                if stop.stopped() {
                    break;
                }
                let (source, recipe) = match hint {
                    Hint::Source(source, recipe) => (source, recipe),
                    Hint::Fragment(request) => {
                        fragments[prepare_request(&mut compiler, &flights, &predictions, *request, "fragment")] += 1;
                        continue;
                    }
                };
                if let Some(recipe) = recipe {
                    let decode = if source.analysis_result_ready() {
                        None
                    } else if let Some(permit) = try_permit(&source) {
                        Some(permit)
                    } else {
                        exact[3] += 1;
                        continue;
                    };
                    let spec =
                        recipe.exact(&source, constant_alignment, caps.canonical_vertex_inputs);
                    drop(decode);
                    exact[prepare(caps, &mut compiler, &flights, &predictions, &source, spec, "source")] += 1;
                } else if let Some(recipes) = index.get(&source.identity()) {
                    for recipe in recipes {
                        if stop.stopped() {
                            break;
                        }
                        let spec = recipe.exact(&root, &source).ok();
                        observed[prepare(caps, &mut compiler, &flights, &predictions, &source, spec, "observed")] += 1;
                    }
                }
            }
            for (origin, [cached, joined, queued, pressure, declined]) in
                [("observed", observed), ("source", exact), ("fragment", fragments)]
            {
                eprintln!("native.shader_lead done origin={origin} cached={cached} existing_flight={joined} queued={queued} pressure={pressure} declined={declined}");
            }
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
            eprintln!("native shader lead lane panicked");
        }
    }
}

fn try_permit(source: &n::Source) -> Option<CompilationPermit> {
    static NO_WAIT: AtomicBool = AtomicBool::new(false);
    let estimate = CompilationPermit::cold_initial_estimate(n::cold_source_bytes(source));
    CompilationPermit::try_acquire_isolated(estimate, &NO_WAIT)
        .ok()
        .filter(|permit| permit.bytes() >= estimate)
}

fn prepare(
    caps: ShaderCaps,
    compiler: &mut n::Compiler,
    flights: &artifact_flights::Flights,
    predictions: &artifact_flights::Predictions,
    source: &Arc<n::Source>,
    spec: Option<n::Specialization>,
    origin: &'static str,
) -> usize {
    let Some(spec) = spec.and_then(|spec| caps.specialize(source, spec).ok()) else {
        return 4;
    };
    let Ok(request) = n::ExecutableRequest::new(Arc::clone(source), spec) else {
        return 4;
    };
    prepare_request(compiler, flights, predictions, request, origin)
}

fn prepare_request(
    compiler: &mut n::Compiler,
    flights: &artifact_flights::Flights,
    predictions: &artifact_flights::Predictions,
    request: n::ExecutableRequest,
    origin: &'static str,
) -> usize {
    if compiler
        .load_executable(&request)
        .is_ok_and(|hit| hit.is_some())
    {
        return 0;
    }
    if platform::replay_cache_only() {
        // Speculation may prefetch existing bytes, but only real guest demand
        // may reject a replay for missing coverage.
        return 1;
    }
    // Keep discovering independent exact requests while the shared compiler
    // owner performs cold work. Admission does not retain a separate producer.
    match predictions.submit(Arc::new(request), flights, origin) {
        Some(true) => 2,
        Some(false) => 1,
        None => 3,
    }
}
