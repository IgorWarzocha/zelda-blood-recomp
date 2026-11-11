//! Cheap Linux process counters sampled at 2 Hz, on the existing UI tick.
//! CPU is process usage as a fraction of all logical CPU capacity; tick units
//! cancel against /proc/stat, so no guessed USER_HZ or extra monitoring service.
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct System {
    last: Option<Instant>,
    cpu: Option<(u64, u64)>,
    pub cpu_percent: Option<f64>,
    pub rss_kib: Option<u64>,
}

impl System {
    pub fn sample(&mut self) {
        if self
            .last
            .is_some_and(|at| at.elapsed() < Duration::from_millis(500))
        {
            return;
        }
        self.last = Some(Instant::now());
        self.rss_kib = std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|text| {
                text.lines().find_map(|line| {
                    line.strip_prefix("VmRSS:")?
                        .split_whitespace()
                        .next()?
                        .parse()
                        .ok()
                })
            });
        let counters = cpu_counters();
        self.cpu_percent =
            counters
                .zip(self.cpu)
                .and_then(|((process, total), (old_process, old_total))| {
                    let total = total.checked_sub(old_total)?;
                    let process = process.checked_sub(old_process)?;
                    (total > 0).then(|| 100.0 * process as f64 / total as f64)
                });
        self.cpu = counters;
    }
}

fn cpu_counters() -> Option<(u64, u64)> {
    let process = std::fs::read_to_string("/proc/self/stat").ok()?;
    // comm may contain spaces and parentheses; the final ')' closes it.
    let fields: Vec<_> = process.rsplit_once(')')?.1.split_whitespace().collect();
    let process = fields
        .get(11)?
        .parse::<u64>()
        .ok()?
        .checked_add(fields.get(12)?.parse::<u64>().ok()?)?;
    let machine = std::fs::read_to_string("/proc/stat").ok()?;
    // guest and guest_nice are already included in user/nice; do not add twice.
    let total = machine
        .lines()
        .next()?
        .split_whitespace()
        .skip(1)
        .take(8)
        .try_fold(0u64, |sum, field| {
            sum.checked_add(field.parse::<u64>().ok()?)
        })?;
    Some((process, total))
}
