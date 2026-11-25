//! Independent report lanes at an existing resolve cut. A lane starts with a
//! reset (or has only timestamps), so it cannot read another lane's SUM.
const ROW: usize = 8;
pub(in crate::program) const DIRECTORY: usize = 7;

pub(in crate::program) struct Plan {
    directory: usize,
    lanes: usize,
    report_words: Vec<usize>,
    counters: Vec<u64>,
    ranges: Vec<(u64, u64)>,
}

impl Plan {
    /// Append a lane directory without changing the ordered fallback rows.
    /// Compare, gate and incoming SUM users keep their exact serial path.
    pub fn append(words: &mut Vec<u64>, count: usize) -> Option<Self> {
        let mut phases: Vec<(usize, u64)> = Vec::new();
        let mut report_words = Vec::new();
        let mut last = Vec::<(u64, usize)>::new();
        for (row, step) in words[..count * ROW].chunks_exact(ROW).enumerate() {
            let counter = step[1];
            match step[0] {
                0 => {
                    phases.push((row, counter));
                    match last.iter_mut().find(|(address, _)| *address == counter) {
                        Some((_, phase)) => *phase = phases.len() - 1,
                        None => last.push((counter, phases.len() - 1)),
                    }
                }
                2 => {
                    if phases.last().is_none_or(|&(_, owner)| owner == 0) {
                        phases.push((row, 0));
                    }
                }
                1 | 3 if phases.last().is_some_and(|&(_, owner)| owner == counter) => {}
                _ => return None,
            }
            if matches!(step[0], 2 | 3) {
                report_words.push(row * ROW + 2);
            }
        }
        if phases.len() < 2 || report_words.len() < 2 {
            return None;
        }
        let directory = words.len();
        let mut publish = vec![false; phases.len()];
        for &(_, phase) in &last {
            publish[phase] = true;
        }
        for (lane, &(first, _)) in phases.iter().enumerate() {
            let end = phases.get(lane + 1).map_or(count, |&(row, _)| row);
            // Maximum 256 rows. Preserve one original terminal writer per
            // counter even when it ends with a reset and emits no report.
            words.push(first as u64 | (end as u64) << 16 | u64::from(publish[lane]) << 32);
        }
        let ranges = Vec::with_capacity(report_words.len() + last.len());
        let mut plan = Self {
            directory,
            lanes: phases.len(),
            counters: last.into_iter().map(|(address, _)| address).collect(),
            ranges,
            report_words,
        };
        plan.refresh(words);
        Some(plan)
    }

    /// Native Span allocations have exclusive physical storage; aliases
    /// to an admitted raw range keep its actual device address. The exact
    /// 16-byte report records must be disjoint from each other and SUM.
    /// Reopen this proof only when a report address changes.
    pub fn refresh(&mut self, words: &mut [u64]) {
        self.ranges.clear();
        self.ranges
            .extend(self.counters.iter().map(|&address| (address, address + 8)));
        self.ranges.extend(self.report_words.iter().map(|&word| {
            let address = words[word];
            (address, address + 16)
        }));
        self.ranges.sort_unstable();
        words[DIRECTORY] = if self.ranges.windows(2).all(|pair| pair[0].1 <= pair[1].0) {
            self.directory as u64 | (self.lanes as u64) << 32
        } else {
            0
        };
    }

    pub fn work(&self, words: &[u64]) -> [u64; 3] {
        if words[DIRECTORY] == 0 {
            [0, 0, 1]
        } else {
            [1, self.lanes as u64, 0]
        }
    }

    pub fn bytes(&self) -> u64 {
        (self.counters.capacity() * 8
            + self.ranges.capacity() * 16
            + self.report_words.capacity() * std::mem::size_of::<usize>()) as u64
    }
}
