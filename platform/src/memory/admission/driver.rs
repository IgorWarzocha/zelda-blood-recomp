//! Whole-call driver cohorts. Charge growth is a conservative cohort envelope,
//! never attributed to one driver job or refunded from a sampled small RSS.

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
    // The old 64 MiB + 256 bytes/word admitted opaque RADV heaps together
    // before their allocations grew. This floor survives every small sample.
    round(
        (256u64 << 20)
            .saturating_add((words as u64).saturating_mul(8192))
            .max(512u64 << 20),
    )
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
}

pub(super) struct Budget {
    classes: [Class; CLASSES],
    active: usize,
    window: usize,
    ceiling: usize,
    required_waiters: usize,
    cohort_start: Option<u64>,
    cohort_peak: u64,
    cohort_classes: u16,
    cohort_success: u16,
    pressure: bool,
    untrained_active: bool,
}

impl Budget {
    pub const fn new() -> Self {
        Self {
            classes: [Class {
                trained: false,
                envelope: 0,
            }; CLASSES],
            active: 0,
            window: 1,
            ceiling: 1,
            required_waiters: 0,
            cohort_start: None,
            cohort_peak: 0,
            cohort_classes: 0,
            cohort_success: 0,
            pressure: false,
            untrained_active: false,
        }
    }

    pub fn waiting(&mut self, add: bool) {
        if add {
            self.required_waiters += 1;
        } else {
            self.required_waiters -= 1;
        }
    }

    pub fn priority(&self) -> bool {
        self.required_waiters != 0
    }

    pub fn estimate(&self, work: Work) -> u64 {
        initial_estimate(work.words).max(self.classes[work.class()].envelope)
    }

    pub fn eligible(&self, work: Work) -> bool {
        if self.untrained_active && self.active != 0 {
            return false;
        }
        let class = self.classes[work.class()];
        if !class.trained {
            // An unknown class first earns a real required completion alone.
            return work.required && self.active == 0;
        }
        let window = self.window.min(work.ceiling.max(1));
        if work.required {
            self.active < window
        } else {
            !self.priority() && !self.pressure && self.active < window.saturating_sub(1)
        }
    }

    pub fn observe(
        &mut self,
        pressure: Option<super::super::MemoryPressure>,
        reserve: u64,
        reserved: u64,
    ) {
        if self.active == 0 {
            return;
        }
        if let Some(charge) = pressure.and_then(|p| p.cgroup_charge) {
            self.cohort_peak = self.cohort_peak.max(charge);
        }
        if !self.pressure
            && pressure.is_none_or(|p| p.available_bytes <= reserve.saturating_add(reserved))
        {
            self.pressure = true;
            self.window = (self.window / 2).max(1);
            eprintln!(
                "compiler.driver pressure window={} active={} reserved={reserved}; new speculation paused, admitted whole-call credits retained",
                self.window, self.active
            );
        }
    }

    pub fn admit(
        &mut self,
        work: Work,
        pressure: Option<super::super::MemoryPressure>,
        bytes: u64,
    ) -> Reservation {
        if self.active == 0 {
            self.cohort_start = pressure.and_then(|p| p.cgroup_charge);
            self.cohort_peak = self.cohort_start.unwrap_or(0);
            self.cohort_classes = 0;
            self.cohort_success = 0;
            self.pressure = false;
            self.untrained_active = false;
        }
        self.ceiling = work.ceiling.max(1);
        if !self.classes[work.class()].trained {
            // A concurrency window earned by another compiler/size class is
            // not evidence for this first whole-call expansion.
            self.window = 1;
        }
        self.active += 1;
        self.untrained_active |= !self.classes[work.class()].trained;
        self.cohort_classes |= 1 << work.class();
        eprintln!(
            "compiler.driver admitted kind={:?} class={} required={} active={} window={} ceiling={} whole_call_credits={bytes} trained={}",
            work.kind,
            work.class(),
            work.required,
            self.active,
            self.window,
            self.ceiling,
            self.classes[work.class()].trained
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
        if let Some(charge) = pressure.and_then(|p| p.cgroup_charge) {
            self.cohort_peak = self.cohort_peak.max(charge);
        }
        self.active -= 1;
        if job.successful {
            self.cohort_success |= 1 << job.class;
        }
        if self.active != 0 {
            return;
        }
        let growth = self
            .cohort_start
            .map_or(0, |start| self.cohort_peak.saturating_sub(start));
        for (index, class) in self.classes.iter_mut().enumerate() {
            if self.cohort_classes & (1 << index) != 0 {
                // Includes other allocations during this cohort. Apply the
                // WHOLE observed envelope to each class, never divide by jobs.
                class.envelope = class.envelope.max(round(growth));
                class.trained |= self.cohort_start.is_some()
                    && pressure.is_some_and(|p| p.cgroup_charge.is_some())
                    && self.cohort_success & (1 << index) != 0;
            }
        }
        let envelope = self
            .classes
            .iter()
            .enumerate()
            .filter(|(index, _)| self.cohort_classes & (1 << index) != 0)
            .map(|(_, class)| class.envelope)
            .max()
            .unwrap_or(0)
            .max(512 << 20);
        if !self.pressure
            && self.cohort_start.is_some()
            && pressure.is_some_and(|p| p.cgroup_charge.is_some())
            && self.cohort_success != 0
            && headroom >= envelope.saturating_mul(2)
        {
            self.window = (self.window + 1).min(self.ceiling);
        }
        eprintln!(
            "compiler.driver cohort complete observed_charge_growth={growth} measured={} window={} ceiling={} pressure={} next_headroom={headroom}; conservative cohort envelope, not per-job heap attribution",
            self.cohort_start.is_some() && pressure.is_some_and(|p| p.cgroup_charge.is_some()),
            self.window,
            self.ceiling,
            self.pressure
        );
    }
}

impl Default for Budget {
    fn default() -> Self {
        Self::new()
    }
}

fn round(bytes: u64) -> u64 {
    const UNIT: u64 = 256 << 20;
    bytes.saturating_add(UNIT - 1) / UNIT * UNIT
}
