//! ZELDA_NVN_LAUNCH_PROVENANCE=1 adds selected device-cache binding decisions
//! to an active frame-causal capture. Site and product tags identify original
//! allocations within this capture only; installed is a device-local entry
//! generation (zero means not applicable). These are not issue/completion
//! receipts. Absence proves nothing about products from before the window.
use super::*;
use platform::frame_trace;
use std::{fmt, sync::OnceLock};

const EVENT: &str = "nvn_launch_provenance";
const SITES: usize = 12;
const VISITS: usize = 96;
mod issue;
pub(crate) use issue::{Occurrence, accepted, mark_launch, physical_observed};

#[derive(Default)]
struct Window {
    sites: Vec<Site>,
    site_limit_reported: bool,
    // Guard the actual owner allocations against ABA for the whole capture.
    // The visit bound also bounds this index (at most five owners per visit).
    products: std::collections::HashMap<usize, Weak<Binding>>,
    issue: issue::Window,
}

struct Site {
    plan: WeakPlan,
    visits: usize,
}

#[derive(Default)]
pub(super) enum Check {
    #[default]
    NotChecked,
    Absent,
    ExpiredWrapper,
    Candidate {
        product: Weak<Binding>,
        installed: u64,
        outcome: Result<(), stats::BindingMiss>,
    },
}

impl Check {
    pub(super) fn observed(
        &mut self,
        product: &Arc<Binding>,
        installed: u64,
        outcome: Result<(), stats::BindingMiss>,
    ) {
        *self = Self::Candidate {
            product: Arc::downgrade(product),
            installed,
            outcome,
        };
    }

    fn product(&self) -> Option<&Weak<Binding>> {
        match self {
            Self::Candidate { product, .. } => Some(product),
            _ => None,
        }
    }
}

impl fmt::Display for Check {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotChecked => out.write_str("not_checked"),
            Self::Absent => out.write_str("absent"),
            Self::ExpiredWrapper => out.write_str("expired_wrapper"),
            Self::Candidate {
                product,
                installed,
                outcome,
            } => {
                let reason = outcome.map_or_else(stats::BindingMiss::label, |()| "exact");
                write!(out, "{reason}:{:x}:{installed}", label(product))
            }
        }
    }
}

pub(super) struct Visit {
    site: usize,
    visit: usize,
    rebind: bool,
    pub(super) fast: Check,
    pub(super) device: Check,
    pub(super) raced: Check,
    pub(super) built: Option<Weak<Binding>>,
    pub(super) retained: &'static str,
    pub(super) loan: &'static str,
    pub(super) installed: u64,
}

/// Exact selected decision, carried only until its original Launch is made.
#[derive(Clone, Copy)]
pub(crate) struct Sample {
    site: usize,
    visit: usize,
}

fn window() -> &'static Mutex<Window> {
    static WINDOW: OnceLock<Mutex<Window>> = OnceLock::new();
    WINDOW.get_or_init(Mutex::default)
}

fn label(product: &Weak<Binding>) -> usize {
    product.as_ptr() as usize
}

#[inline]
pub(crate) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("ZELDA_NVN_LAUNCH_PROVENANCE").as_deref() == Ok("1"))
        && frame_trace::event_enabled(EVENT)
}

pub(super) fn removed(product: &Arc<Binding>, installed: u64, reason: &'static str) {
    if enabled() {
        removed_selected(product, installed, reason);
    }
}

#[cold]
fn removed_selected(product: &Arc<Binding>, installed: u64, reason: &'static str) {
    // Only report exact previously sampled owners. Removal may race the first
    // completed sample; absence of this event is not a retained-owner claim.
    let label = Arc::as_ptr(product) as usize;
    if window().lock().unwrap().products.contains_key(&label) {
        frame_trace::event(
            EVENT,
            format_args!("removed={label:x} installed={installed} reason={reason}"),
        );
    }
}

impl Visit {
    #[cold]
    pub(super) fn begin(plan: &LaunchPlan, rebind: bool) -> Option<Self> {
        let mut window = window().lock().unwrap();
        let at = match window.sites.iter().position(|site| site.plan.matches(plan)) {
            Some(at) => at,
            None if window.sites.len() < SITES => {
                let at = window.sites.len();
                window.sites.push(Site {
                    plan: plan.downgrade(),
                    visits: 0,
                });
                at
            }
            None => {
                if !std::mem::replace(&mut window.site_limit_reported, true) {
                    drop(window);
                    frame_trace::event(EVENT, format_args!("coverage=site_cap sites={SITES}"));
                }
                return None;
            }
        };
        let site = &mut window.sites[at];
        let label = site.plan.0.as_ptr() as usize;
        if site.visits >= VISITS {
            if site.visits == VISITS {
                site.visits += 1;
                drop(window);
                frame_trace::event(
                    EVENT,
                    format_args!("coverage=visit_cap site={label:x} visits={VISITS}"),
                );
            }
            return None;
        }
        site.visits += 1;
        Some(Self {
            site: label,
            visit: site.visits,
            rebind,
            fast: Check::default(),
            device: Check::default(),
            raced: Check::default(),
            built: None,
            retained: "not_attempted",
            loan: "none",
            installed: 0,
        })
    }

    #[cold]
    pub(super) fn finish(self, result: &Result<Arc<Ready>, Error>) -> Option<Sample> {
        let chosen = result
            .as_ref()
            .ok()
            .map(|ready| Arc::downgrade(&ready.product));
        let mut window = window().lock().unwrap();
        for product in [
            self.fast.product(),
            self.device.product(),
            self.raced.product(),
            self.built.as_ref(),
        ]
        .into_iter()
        .flatten()
        .chain(chosen.iter())
        {
            window
                .products
                .entry(label(product))
                .or_insert_with(|| product.clone());
        }
        drop(window);
        let built = self.built.as_ref().map_or(0, label);
        let chosen = chosen.as_ref().map_or(0, label);
        let phase = if self.rebind {
            "ordered_rebind"
        } else {
            "prepare"
        };
        let result = if result.is_ok() { "ready" } else { "failed" };
        frame_trace::event(
            EVENT,
            format_args!(
                "site={:x} visit={} phase={phase} fast={} device={} race={} built={built:x} chosen={chosen:x} retention={} installed={} loan={} result={result} prior_history=unknown",
                self.site,
                self.visit,
                self.fast,
                self.device,
                self.raced,
                self.retained,
                self.installed,
                self.loan,
            ),
        );
        (chosen != 0).then_some(Sample {
            site: self.site,
            visit: self.visit,
        })
    }
}
