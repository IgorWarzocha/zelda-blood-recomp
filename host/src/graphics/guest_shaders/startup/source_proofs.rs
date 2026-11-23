//! Known compute products lend the original decoded source to the live owner.
use super::*;

const MAX_BYTES: usize = 256 * 1024 * 1024;
const MAX_SOURCES: usize = 512;

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct ComputeProducts {
    pub(super) artifacts: Vec<Arc<n::Artifact>>,
    awaiting_first_use: HashMap<[u8; 32], (Arc<n::Source>, usize)>,
    bytes: usize,
}

impl ComputeProducts {
    fn admit(&mut self, identity: [u8; 32], proof: n::StartupAnalysis) -> bool {
        let bytes = proof.retained_bytes().saturating_add(96);
        if self.awaiting_first_use.len() >= MAX_SOURCES || bytes > MAX_BYTES - self.bytes {
            return false;
        }
        self.bytes += bytes;
        self.awaiting_first_use
            .insert(identity, (proof.publish(), bytes));
        true
    }

    pub(in crate::graphics::guest_shaders) fn observe(
        &mut self,
        source: &n::Source,
        identity: [u8; 32],
    ) {
        if self.awaiting_first_use.is_empty()
            || !self
                .awaiting_first_use
                .get(&identity)
                .is_some_and(|(owner, _)| std::ptr::eq(owner.as_ref(), source))
        {
            return;
        }
        // The consuming program/template already owns this same Arc.
        let (_, bytes) = self.awaiting_first_use.remove(&identity).unwrap();
        self.bytes -= bytes;
        eprintln!(
            "native.startup compute_source_consumed source={} bytes={bytes} remaining_bytes={}; same live Source owner",
            hex(identity),
            self.bytes,
        );
    }
}

#[derive(Default)]
pub(super) struct Claims(Mutex<HashSet<[u8; 32]>>);

pub(super) struct Attempt {
    identity: [u8; 32],
    proof: Option<n::StartupAnalysis>,
    elapsed: std::time::Duration,
}

impl Claims {
    pub(super) fn prepare(&self, source: &Arc<n::Source>) -> Option<Attempt> {
        let identity = source.identity();
        if !self.0.lock().unwrap().insert(identity) {
            return None;
        }
        let started = Instant::now();
        let proof = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            source.prepare_startup_compute()
        }))
        .ok()
        .and_then(Result::ok);
        Some(Attempt {
            identity,
            proof,
            elapsed: started.elapsed(),
        })
    }
}

#[derive(Default)]
pub(super) struct Preparation {
    admitted: usize,
    over_budget: usize,
    unavailable: usize,
    worker_elapsed: std::time::Duration,
}

impl Preparation {
    pub(super) fn admit(&mut self, products: &mut ComputeProducts, attempt: Option<Attempt>) {
        let Some(attempt) = attempt else { return };
        self.worker_elapsed += attempt.elapsed;
        if let Some(proof) = attempt.proof {
            if products.admit(attempt.identity, proof) {
                self.admitted += 1;
            } else {
                self.over_budget += 1;
            }
        } else {
            self.unavailable += 1;
        }
    }

    pub(super) fn report(&self, products: &ComputeProducts) {
        eprintln!(
            "native.startup compute_source_proofs admitted={} over_budget={} unavailable={} retained_bytes={} summed_worker_ms={}; original Source owners, not live input admission",
            self.admitted,
            self.over_budget,
            self.unavailable,
            products.bytes,
            self.worker_elapsed.as_millis(),
        );
    }
}
