//! ZELDA_NVN_LAUNCH_PROVENANCE=1 adds selected device-cache binding decisions
//! to an active frame-causal capture. Site and product tags identify original
//! allocations within this capture only; installed is a device-local entry
//! generation (zero means not applicable). These are not issue/completion
//! receipts. Absence proves nothing about products from before the window.
use super::*;
use platform::frame_trace;
use std::{fmt, sync::OnceLock};

const EVENT: &str = "nvn_launch_provenance";
const SITES_PER_COHORT: usize = 4;
const VISITS: usize = 96;
mod issue;
pub(crate) use issue::{Occurrence, accepted, mark_launch, physical_observed};

#[derive(Default)]
struct Window {
    cohorts: [Sites; 3],
    // Guard the actual owner allocations against ABA for the whole capture.
    // The visit bound also bounds this index (at most five owners per visit).
    products: std::collections::HashMap<usize, Weak<Binding>>,
    issue: issue::Window,
}

#[derive(Default)]
struct Sites {
    rows: Vec<Site>,
    cap_reported: bool,
}

struct Site {
    plan: WeakPlan,
    visits: usize,
}

#[derive(Clone, Copy)]
pub(super) enum Cohort {
    Control,
    Build,
    MismatchHit,
}

impl Cohort {
    const ALL: [Self; 3] = [Self::Control, Self::Build, Self::MismatchHit];

    fn label(self) -> &'static str {
        match self {
            Self::Control => "control",
            Self::Build => "build",
            Self::MismatchHit => "mismatch_hit",
        }
    }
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

    pub(super) fn mismatch(&self) -> bool {
        matches!(
            self,
            Self::Candidate {
                outcome: Err(_),
                ..
            }
        )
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

pub(super) struct Visit<'a> {
    plan: &'a LaunchPlan,
    selected: Option<(Sample, Cohort)>,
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

enum Selection {
    Visit(Sample, Cohort),
    AwaitDecision,
    Truncated,
    SiteCap(Cohort, bool),
    VisitCap(usize),
}

fn select(plan: &LaunchPlan, requested: Cohort) -> Selection {
    let mut window = window().lock().unwrap();
    let existing = Cohort::ALL.into_iter().find_map(|cohort| {
        window.cohorts[cohort as usize]
            .rows
            .iter()
            .position(|site| site.plan.matches(plan))
            .map(|at| (cohort, at))
    });
    let (cohort, at) = if let Some(existing) = existing {
        existing
    } else {
        let reserved = window.cohorts[1..]
            .iter()
            .any(|sites| sites.rows.len() < SITES_PER_COHORT);
        let cohort = &mut window.cohorts[requested as usize];
        if cohort.rows.len() == SITES_PER_COHORT {
            let pending = matches!(requested, Cohort::Control) && reserved;
            return if std::mem::replace(&mut cohort.cap_reported, true) {
                if pending {
                    Selection::AwaitDecision
                } else {
                    Selection::Truncated
                }
            } else {
                Selection::SiteCap(requested, pending)
            };
        }
        let at = cohort.rows.len();
        cohort.rows.push(Site {
            plan: plan.downgrade(),
            visits: 0,
        });
        (requested, at)
    };
    let site = &mut window.cohorts[cohort as usize].rows[at];
    let label = site.plan.0.as_ptr() as usize;
    if site.visits == VISITS {
        site.visits += 1;
        return Selection::VisitCap(label);
    }
    if site.visits > VISITS {
        return Selection::Truncated;
    }
    site.visits += 1;
    Selection::Visit(
        Sample {
            site: label,
            visit: site.visits,
        },
        cohort,
    )
}

impl Selection {
    fn record_caps(self) -> Option<Option<(Sample, Cohort)>> {
        match self {
            Self::Visit(sample, cohort) => Some(Some((sample, cohort))),
            Self::AwaitDecision => Some(None),
            Self::Truncated => None,
            Self::SiteCap(cohort, pending) => {
                frame_trace::event(
                    EVENT,
                    format_args!(
                        "coverage=site_cap cohort={} sites={SITES_PER_COHORT}",
                        cohort.label()
                    ),
                );
                pending.then_some(None)
            }
            Self::VisitCap(site) => {
                frame_trace::event(
                    EVENT,
                    format_args!("coverage=visit_cap site={site:x} visits={VISITS}"),
                );
                None
            }
        }
    }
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

impl<'a> Visit<'a> {
    #[cold]
    pub(super) fn begin(plan: &'a LaunchPlan, rebind: bool) -> Option<Self> {
        Some(Self {
            plan,
            selected: select(plan, Cohort::Control).record_caps()?,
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

    pub(super) fn nominate(&mut self, cohort: Cohort) {
        if self.selected.is_none() {
            self.selected = select(self.plan, cohort).record_caps().flatten();
        }
    }

    #[cold]
    pub(super) fn finish(self, result: &Result<Arc<Ready>, Error>) -> Option<Sample> {
        let (sample, cohort) = self.selected?;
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
                "site={:x} visit={} cohort={} phase={phase} fast={} device={} race={} built={built:x} chosen={chosen:x} retention={} installed={} loan={} result={result} prior_history=unknown",
                sample.site,
                sample.visit,
                cohort.label(),
                self.fast,
                self.device,
                self.raced,
                self.retained,
                self.installed,
                self.loan,
            ),
        );
        (chosen != 0).then_some(sample)
    }
}
