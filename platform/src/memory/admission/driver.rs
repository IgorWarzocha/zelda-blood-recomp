//! Individual call envelopes and finite, homogeneous driver cohorts.
//! Process charge growth includes other allocations. It never refunds credits.
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Ticket(u64);

struct RequiredWaiter {
    ticket: Ticket,
    class: Option<usize>,
}

/// Compute and graphics compiler heaps need independent measurements. A fast
/// cached compute completion cannot qualify a new graphics expansion class.
#[derive(Clone, Copy, Debug)]
pub enum DriverKind {
    Unspecified,
    Compute,
    Graphics,
}

const CLASSES: usize = 12;

pub(super) fn initial_estimate(words: usize) -> u64 {
    // Observed RADV NIR/ACO cold PSO RSS growth is 28–272 MiB across shaders.
    // The prior 512 MiB + 8192 B/word formula charged 1.50–2.10 GiB per PSO
    // (a 21–55x overestimate) and throttled 16T machines to 1–3 workers.
    // Keep a realistic floor + proportional slope; measured cgroup growth still
    // expands class.envelope upward if a specific class grows further.
    round((64u64 << 20).saturating_add((words as u64).saturating_mul(512)))
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Work {
    pub words: usize,
    pub kind: DriverKind,
    pub ceiling: usize,
    pub required: bool,
}

impl Work {
    fn class(self) -> usize {
        self.kind as usize * 4
            + match self.words {
                0..=16384 => 0,
                16385..=65536 => 1,
                65537..=262144 => 2,
                _ => 3,
            }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Reservation {
    class: usize,
    pub successful: bool,
}

#[derive(Clone, Copy)]
struct Class {
    trained: bool,
    envelope: u64,
    parallel_envelope: u64,
    window: usize,
}

struct Cohort {
    class: usize,
    issued: usize,
    limit: usize,
    ceiling: usize,
    credits: u64,
    start: Option<u64>,
    peak: u64,
    measured: bool,
    successful: bool,
    closed: bool,
    pressure: bool,
}

pub(super) struct Budget {
    classes: [Class; CLASSES],
    active: usize,
    required_waiters: VecDeque<RequiredWaiter>,
    next_ticket: u64,
    cohort: Option<Cohort>,
}

impl Budget {
    pub const fn new() -> Self {
        Self {
            classes: [Class {
                trained: false,
                envelope: 0,
                parallel_envelope: 0,
                window: 1,
            }; CLASSES],
            active: 0,
            required_waiters: VecDeque::new(),
            next_ticket: 0,
            cohort: None,
        }
    }

    pub fn register(&mut self, work: Work) -> std::io::Result<Ticket> {
        self.register_class(Some(work.class()))
    }

    pub fn register_isolated(&mut self) -> std::io::Result<Ticket> {
        self.register_class(None)
    }

    fn register_class(&mut self, class: Option<usize>) -> std::io::Result<Ticket> {
        let ticket = Ticket(self.next_ticket);
        self.next_ticket = self
            .next_ticket
            .checked_add(1)
            .ok_or_else(|| std::io::Error::other("driver request identity exhausted"))?;
        self.required_waiters
            .push_back(RequiredWaiter { ticket, class });
        Ok(ticket)
    }

    pub fn unregister(&mut self, ticket: Ticket) {
        if let Some(index) = self
            .required_waiters
            .iter()
            .position(|row| row.ticket == ticket)
        {
            self.required_waiters.remove(index);
        }
    }

    pub fn priority(&self) -> bool {
        !self.required_waiters.is_empty()
    }

    pub fn is_oldest(&self, ticket: Ticket) -> bool {
        self.required_waiters
            .front()
            .is_some_and(|row| row.ticket == ticket)
    }

    pub fn estimate(&self, work: Work) -> u64 {
        initial_estimate(work.words).max(self.classes[work.class()].envelope)
    }

    fn next_limit(&self, work: Work, headroom: u64) -> usize {
        let class = self.classes[work.class()];
        if !class.trained {
            return 1;
        }
        let estimate = self.estimate(work);
        // A multi-call peak limits future concurrency. It is neither divided
        // among its members nor charged again to every individual call.
        if class.parallel_envelope != 0
            && headroom < class.parallel_envelope.saturating_add(estimate)
        {
            return 1;
        }
        class
            .window
            .min(work.ceiling.max(1))
            .min(usize::try_from((headroom / estimate).max(1)).unwrap_or(usize::MAX))
    }

    pub fn eligible(&self, work: Work, headroom: u64, ticket: Option<Ticket>) -> bool {
        let limit = if let Some(cohort) = &self.cohort {
            let limit = cohort.limit.min(work.ceiling.max(1));
            let trained = self.classes[cohort.class].trained;
            let max_issued = if trained {
                limit.saturating_mul(8)
            } else {
                limit
            };
            if cohort.class != work.class() || cohort.closed || cohort.issued >= max_issued {
                return false;
            }
            limit
        } else {
            if !self.classes[work.class()].trained && !work.required {
                return false;
            }
            self.next_limit(work, headroom)
        };
        if work.required {
            // A live cohort can admit only its oldest matching waiter. Once it
            // drains, the oldest required request owns the next cohort.
            let next = if self.cohort.is_some() {
                self.required_waiters
                    .iter()
                    .find(|row| row.class == Some(work.class()))
            } else {
                self.required_waiters.front()
            };
            next.is_some_and(|row| Some(row.ticket) == ticket && row.class == Some(work.class()))
                && self.active < limit
        } else {
            !self.priority() && self.active < limit.saturating_sub(1)
        }
    }

    pub fn observe(
        &mut self,
        pressure: Option<super::super::MemoryPressure>,
        reserve: u64,
        reserved: u64,
    ) {
        let Some(cohort) = &mut self.cohort else {
            return;
        };
        cohort.observe(pressure);
        if !cohort.pressure
            && pressure.is_none_or(|p| p.available_bytes <= reserve.saturating_add(reserved))
        {
            cohort.pressure = true;
            cohort.closed = true;
            let class = &mut self.classes[cohort.class];
            class.window = (class.window / 2).max(1);
            eprintln!(
                "compiler.driver pressure class={} members={} window={} active={} reserved={reserved}; cohort closed, admitted whole-call credits retained",
                cohort.class, cohort.issued, class.window, self.active,
            );
        }
    }

    pub fn admit(
        &mut self,
        work: Work,
        pressure: Option<super::super::MemoryPressure>,
        bytes: u64,
        headroom: u64,
    ) -> Reservation {
        if self.cohort.is_none() {
            let start = observed_charge(pressure);
            self.cohort = Some(Cohort {
                class: work.class(),
                issued: 0,
                limit: self.next_limit(work, headroom),
                ceiling: work.ceiling.max(1),
                credits: 0,
                start,
                peak: start.unwrap_or(0),
                measured: start.is_some(),
                successful: true,
                closed: false,
                pressure: false,
            });
        }
        let cohort = self.cohort.as_mut().unwrap();
        cohort.limit = cohort.limit.min(work.ceiling.max(1));
        cohort.ceiling = cohort.ceiling.min(work.ceiling.max(1));
        cohort.issued += 1;
        cohort.credits = cohort.credits.saturating_add(bytes);
        self.active += 1;
        eprintln!(
            "compiler.driver admitted kind={:?} class={} words={} required={} active={} members={} limit={} ceiling={} whole_call_credits={bytes} cohort_credits={} trained={}",
            work.kind,
            work.class(),
            work.words,
            work.required,
            self.active,
            cohort.issued,
            cohort.limit,
            cohort.ceiling,
            cohort.credits,
            self.classes[work.class()].trained,
        );
        Reservation {
            class: work.class(),
            successful: false,
        }
    }

    pub fn complete(
        &mut self,
        job: Reservation,
        pressure: Option<super::super::MemoryPressure>,
        headroom: u64,
    ) {
        let cohort = self.cohort.as_mut().unwrap();
        debug_assert_eq!(cohort.class, job.class);
        cohort.observe(pressure);
        cohort.successful &= job.successful;
        // Untrained classes and pressured cohorts drain cleanly before admitting
        // replacements. Trained classes under healthy headroom slide up to
        // `limit * 8` members so 15 workers don't idle behind one slow compile.
        if !self.classes[cohort.class].trained || cohort.pressure {
            cohort.closed = true;
        }
        self.active -= 1;
        if self.active != 0 {
            return;
        }
        let cohort = self.cohort.take().unwrap();
        let growth = cohort
            .start
            .map_or(0, |start| cohort.peak.saturating_sub(start));
        let class = &mut self.classes[cohort.class];
        if cohort.measured {
            if cohort.issued == 1 {
                class.envelope = class.envelope.max(round(growth));
                class.trained |= cohort.successful;
            } else {
                class.parallel_envelope = class.parallel_envelope.max(round(growth));
            }
        }
        let underestimated = cohort.measured && growth > cohort.credits;
        if underestimated {
            // An aggregate overrun warrants serial observation, not an
            // invented attribution of the whole batch to each member.
            class.window = 1;
        } else if cohort.measured
            && cohort.successful
            && !cohort.pressure
            && headroom
                >= class
                    .envelope
                    .max(round(growth))
                    .max(128 << 20)
                    .saturating_mul(2)
        {
            // Ramp multiplicatively (1 -> 2 -> 4 -> 8 -> ceiling) once trained
            // under healthy headroom instead of draining 10 serial cohorts.
            let next = if class.window == 1 {
                2
            } else {
                class.window.saturating_mul(2)
            };
            class.window = next.min(cohort.ceiling);
        }
        eprintln!(
            "compiler.driver cohort complete class={} members={} limit={} credits={} observed_charge_growth={growth} measured={} successful={} window={} ceiling={} pressure={} underestimated={underestimated} single_call_envelope={} parallel_envelope={} next_headroom={headroom}; aggregate growth controls concurrency, credits live until actual return",
            cohort.class,
            cohort.issued,
            cohort.limit,
            cohort.credits,
            cohort.measured,
            cohort.successful,
            class.window,
            cohort.ceiling,
            cohort.pressure,
            class.envelope,
            class.parallel_envelope,
        );
    }
}

fn observed_charge(pressure: Option<super::super::MemoryPressure>) -> Option<u64> {
    pressure.and_then(|p| p.cgroup_charge.or(p.rss_bytes))
}

impl Cohort {
    fn observe(&mut self, pressure: Option<super::super::MemoryPressure>) {
        if let Some(charge) = observed_charge(pressure) {
            self.peak = self.peak.max(charge);
        } else {
            self.measured = false;
        }
    }
}

impl Default for Budget {
    fn default() -> Self {
        Self::new()
    }
}

fn round(bytes: u64) -> u64 {
    const UNIT: u64 = 32 << 20;
    bytes.saturating_add(UNIT - 1) / UNIT * UNIT
}
