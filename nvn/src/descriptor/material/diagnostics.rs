//! Bounded ordered-material ownership evidence in the private causal capture.
//! Weak allocations exclude recycled identities without keeping a resource,
//! cache hit, resolved material or native lease alive.
use super::*;
use platform::frame_trace;
use std::{
    fmt::Write,
    sync::{
        Weak,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

const EVENT: &str = "nvn_ordered_material_owners";
const REQUESTS: usize = 4096;
const OWNERS: usize = 16_384;
const ROWS: usize = 32;

#[derive(Default)]
struct Capture {
    requests: usize,
    owners: HashMap<usize, Weak<dyn Send + Sync>>,
    recipes: HashMap<usize, Weak<dyn SampledImage>>,
}

static CAPTURE: std::sync::LazyLock<Mutex<Capture>> =
    std::sync::LazyLock::new(|| Mutex::new(Capture::default()));
static CAPPED: AtomicBool = AtomicBool::new(false);

fn active() -> bool {
    frame_trace::ordered_material_probe_active() && !CAPPED.load(Relaxed)
}

impl DescriptorMaterial {
    /// Only identities nominated by the active, bounded ownership probe can
    /// join its downstream observations.
    pub fn ordered_probe_join(&self) -> bool {
        active()
            && CAPTURE.lock().is_ok_and(|capture| {
                capture.requests <= REQUESTS && capture.owners.contains_key(&self.identity())
            })
    }
}

pub(super) struct Probe(u64);

impl Probe {
    pub(super) fn begin() -> Option<Self> {
        active().then(|| Self(frame_trace::now_ns()))
    }

    pub(super) fn record(
        self,
        source: &DescriptorMaterial,
        selected: Option<&[usize]>,
        product: Option<&Arc<Material>>,
        lookup: &str,
        route: &str,
    ) {
        let elapsed = frame_trace::now_ns().saturating_sub(self.0);
        let Ok(mut capture) = CAPTURE.lock() else {
            return;
        };
        if capture.requests >= REQUESTS {
            if capture.requests == REQUESTS {
                frame_trace::event(EVENT, format_args!("requests_truncated={REQUESTS}"));
                capture.requests += 1;
                CAPPED.store(true, Relaxed);
            }
            return;
        }
        capture.requests += 1;
        let parent = capture.arc(&source.0);
        let resolved = product.and_then(|material| capture.arc(material));
        let mut rows = String::new();
        for &ordinal in selected.unwrap_or_default().iter().take(ROWS) {
            let _ = write!(rows, " {ordinal}=");
            capture.row(&mut rows, source.logical(ordinal).as_ref());
        }
        let mut live = String::new();
        let mut copied = 0;
        let mut total = 0;
        if let Some(material) = product {
            total = material.descriptors.len() + material.samplers.len() + material.arrays.len();
            for group in material.samplers.iter().take(ROWS) {
                let (binding, first, _) = group.launch_key();
                let id = capture.owner(group.diagnostic_owner());
                let _ = write!(live, " s{binding}:{first}:{}={id:?}", group.count());
                copied += 1;
            }
            for group in material.arrays.iter().take(ROWS - copied) {
                let (binding, first, _) = group.launch_key();
                let id = capture.owner(group.diagnostic_owner());
                let _ = write!(live, " a{binding}:{first}:{}={id:?}", group.count());
                copied += 1;
            }
            for (i, row) in material.descriptors.iter().take(ROWS - copied).enumerate() {
                let ordinal = material.ordinals.as_ref().map_or(i, |all| all[i]);
                let _ = write!(live, " {ordinal}=");
                capture.row(&mut live, Some(row));
                copied += 1;
            }
        }
        let sequence = capture.requests;
        let owner_capped = capture.owners.len() + capture.recipes.len() >= OWNERS;
        drop(capture);
        let selection_count = selected.map(<[usize]>::len);
        let sparse = product
            .filter(|material| material.sparse.len() <= ROWS)
            .map(|m| &m.sparse);
        frame_trace::event(
            EVENT,
            format_args!(
                "edge=resolve seq={sequence} parent={parent:?} resolved={resolved:?} lookup={lookup} route={route} resolve_ns={elapsed} selection_count={selection_count:?} native_total={total} native_copied={copied} owners_capped={owner_capped} sparse={sparse:?} original=[{rows}] native=[{live}]"
            ),
        );
    }
}

impl Capture {
    fn arc<T: Send + Sync + 'static>(&mut self, value: &Arc<T>) -> Option<usize> {
        let weak: Weak<T> = Arc::downgrade(value);
        self.owner(weak)
    }

    fn owner(&mut self, value: Weak<dyn Send + Sync>) -> Option<usize> {
        let id = value.as_ptr() as *const () as usize;
        if self.owners.contains_key(&id) {
            return Some(id);
        }
        if self.owners.len() + self.recipes.len() >= OWNERS {
            return None;
        }
        self.owners.insert(id, value);
        Some(id)
    }

    fn recipe(&mut self, value: &Arc<dyn SampledImage>) -> Option<usize> {
        let id = Arc::as_ptr(value) as *const () as usize;
        if self.recipes.contains_key(&id) {
            return Some(id);
        }
        if self.owners.len() + self.recipes.len() >= OWNERS {
            return None;
        }
        self.recipes.insert(id, Arc::downgrade(value));
        Some(id)
    }

    fn row(&mut self, out: &mut String, row: Option<&Descriptor>) {
        let Some(row) = row else {
            out.push('-');
            return;
        };
        let Descriptor {
            binding,
            element,
            value,
            write,
        } = row;
        let _ = write!(out, "{binding}:{element}:{}:", u8::from(*write));
        use DescriptorValue::*;
        match value {
            NullSampledImage => out.push('n'),
            DeferredSampled(image) => {
                let _ = write!(out, "d{:?}", self.recipe(image));
            }
            OrderedSampled(view) | Texture(view) | Combined(view, _) => {
                let physical = self.owner(view.retained().diagnostic_owner());
                let _ = write!(
                    out,
                    "v{:?}/{physical:?}/{}",
                    self.arc(&view.0),
                    view.surface().identity()
                );
                if let Combined(_, sampler) = value {
                    let _ = write!(out, "/s{:?}", self.arc(&sampler.0));
                }
            }
            Sampler(sampler) => {
                let _ = write!(out, "s{:?}", self.arc(&sampler.0));
            }
            Buffer(slice) => {
                let _ = write!(
                    out,
                    "b{:?}/{}/{}",
                    self.arc(&slice.span.buffer),
                    slice.span.offset,
                    slice.size(),
                );
            }
        }
    }
}
