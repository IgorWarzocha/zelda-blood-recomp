//! Opt-in diagnostic pad. A ready leg is buffered once, then sampled on the
//! real HID poll against host CLOCK_MONOTONIC. A sample never advances time.

use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use crate::map::{NpadButtons, Stick};
use crate::sample::NpadSample;

const NEUTRAL: NpadSample = NpadSample {
    buttons: NpadButtons(0),
    left: Stick::NEUTRAL,
    right: Stick::NEUTRAL,
};

struct State {
    index: u64,
    deadline_ns: u64,
    value: NpadSample,
    // Latest start (one-based) of a required span ending at this transition.
    must_sample: usize,
}

struct Leg {
    end_ns: u64,
    states: Vec<State>,
    next: usize,
    sampled: usize,
    must_sample_at_end: usize,
}

impl Leg {
    fn poll(&mut self, now: u64) -> Result<Option<&State>, usize> {
        while self.next < self.states.len() && self.states[self.next].deadline_ns <= now {
            let required = self.states[self.next].must_sample;
            if self.sampled < required {
                return Err(required - 1);
            }
            self.next += 1;
        }
        if now >= self.end_ns {
            if self.sampled < self.must_sample_at_end {
                return Err(self.must_sample_at_end - 1);
            }
            return Ok(None);
        }
        self.sampled = self.next;
        Ok(self.next.checked_sub(1).map(|index| &self.states[index]))
    }
}

pub(crate) struct Replay {
    spool: PathBuf,
    last_leg: u64,
    leg: Option<Leg>,
    trace: Option<BufWriter<File>>,
    trace_rows: u64,
    trace_each_poll: bool,
    failed: bool,
}

pub(crate) fn owner() -> Option<&'static Mutex<Replay>> {
    static OWNER: OnceLock<Option<Mutex<Replay>>> = OnceLock::new();
    OWNER
        .get_or_init(|| {
            std::env::var_os("TOTK_INPUT_REPLAY").map(|path| {
                let spool = PathBuf::from(path);
                let trace = File::create_new(spool.with_file_name("hid-replay.tsv"));
                let mut replay = Replay {
                    spool,
                    last_leg: 0,
                    leg: None,
                    trace: None,
                    trace_rows: 0,
                    trace_each_poll: std::env::var_os("TOTK_INPUT_REPLAY_OBSERVED").is_some(),
                    failed: false,
                };
                match trace {
                    Ok(file) => {
                        let mut file = BufWriter::new(file);
                        let header = "monotonic_ns\tpresent_frame\tleg\tstate\tdeadline_ns\tbuttons\tlx\tly\trx\try";
                        if writeln!(file, "{header}").and_then(|_| file.flush()).is_ok() {
                            eprintln!("input.replay: guest HID polls; spool={}", replay.spool.display());
                            replay.trace = Some(file);
                        } else {
                            replay.fail("cannot write replay trace header");
                        }
                    }
                    Err(error) => replay.fail(error),
                }
                Mutex::new(replay)
            })
        })
        .as_ref()
}

impl Replay {
    fn fail(&mut self, error: impl std::fmt::Display) {
        if !self.failed {
            eprintln!("input.replay FAILED: {error}");
            self.failed = true;
        }
    }

    pub(crate) fn poll(&mut self, frames: u64) -> NpadSample {
        if self.failed {
            return NEUTRAL;
        }
        let Ok(now) = platform::time::now_ns() else {
            self.fail("cannot sample CLOCK_MONOTONIC");
            return NEUTRAL;
        };
        let previous_finished = self.leg.as_ref().is_some_and(|leg| now >= leg.end_ns);
        if previous_finished {
            let leg = self.leg.as_mut().unwrap();
            if let Err(index) = leg.poll(now) {
                let state = leg.states[index].index;
                self.fail(format!(
                    "leg {} missed required state span beginning at {state}; observed_ns={now}",
                    self.last_leg
                ));
                return NEUTRAL;
            }
            self.leg = None;
            eprintln!(
                "input.replay: completed leg={} observed_ns={now}",
                self.last_leg
            );
        }
        // No access to the file while a leg is running. Idle polls can see an
        // atomic publication before its first event, not one file per state.
        if self.leg.is_none() {
            match read_leg(&self.spool, self.last_leg) {
                Ok(Some((number, leg))) => {
                    eprintln!(
                        "input.replay: armed leg={number} states={} first_ns={} observed_ns={now}",
                        leg.states.len(),
                        leg.states[0].deadline_ns
                    );
                    if now >= leg.states[0].deadline_ns {
                        self.fail("leg published too late for its first state");
                        return NEUTRAL;
                    }
                    self.last_leg = number;
                    self.leg = Some(leg);
                }
                Ok(None) => {}
                Err(error) => {
                    self.fail(error);
                    return NEUTRAL;
                }
            }
        }
        let (index, deadline, value) = if let Some(leg) = &mut self.leg {
            match leg.poll(now) {
                Ok(state) => state.map_or((0, 0, NEUTRAL), |s| (s.index, s.deadline_ns, s.value)),
                Err(index) => {
                    let state = leg.states[index].index;
                    self.fail(format!(
                        "leg {} missed required state span beginning at {state}; observed_ns={now}",
                        self.last_leg
                    ));
                    return NEUTRAL;
                }
            }
        } else {
            (0, 0, NEUTRAL)
        };
        if let Some(trace) = self.trace.as_mut() {
            let NpadSample {
                buttons,
                left,
                right,
            } = value;
            self.trace_rows += 1;
            if writeln!(
                trace,
                "{now}\t{frames}\t{}\t{index}\t{deadline}\t{}\t{}\t{}\t{}\t{}",
                self.last_leg, buttons.0, left.x, left.y, right.x, right.y
            )
            .and_then(|_| {
                if self.trace_each_poll || self.trace_rows % 64 == 0 {
                    trace.flush()
                } else {
                    Ok(())
                }
            })
            .is_err()
            {
                self.fail("cannot write HID trace");
                return NEUTRAL;
            }
        }
        value
    }
}

fn read_leg(path: &Path, previous: u64) -> Result<Option<(u64, Leg)>, String> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut lines = BufReader::new(file).lines();
    let Some(header) = lines.next() else {
        return Ok(None);
    };
    let header = header.map_err(|e| e.to_string())?;
    let (number, end) = header.split_once(' ').ok_or("bad replay leg header")?;
    let number: u64 = number.parse().map_err(|_| "bad replay leg number")?;
    if number == previous {
        return Ok(None);
    }
    if number != previous + 1 {
        return Err("replay leg out of order".into());
    }
    let (end, strict) = end
        .strip_suffix(" strict")
        .map_or((end, false), |end| (end, true));
    let end_ns = end.parse().map_err(|_| "bad replay leg end")?;
    let mut states: Vec<State> = Vec::new();
    let mut last = 0u128;
    let mut begins = [0usize; 66];
    for line in lines {
        let line = line.map_err(|e| e.to_string())?;
        let mut fields = line.splitn(3, ' ');
        let index = fields
            .next()
            .and_then(|x| x.parse().ok())
            .ok_or("bad replay state ID")?;
        let deadline_ns = fields
            .next()
            .and_then(|x| x.parse().ok())
            .ok_or("bad replay deadline")?;
        if index == 0
            || deadline_ns >= end_ns
            || states.last().is_some_and(|prev| {
                (if strict {
                    prev.index >= index
                } else {
                    prev.index + 1 != index
                }) || prev.deadline_ns >= deadline_ns
            })
        {
            return Err("replay state ID or deadline out of order".into());
        }
        let mut value = NEUTRAL;
        if !super::live::parse_state(
            fields.next().ok_or("missing replay state")?,
            &mut value.buttons,
            &mut value.left,
            &mut value.right,
        ) {
            return Err("unknown replay control".into());
        }
        // Require an observer for each button press/release and each stick's
        // neutral/active span. Intermediate analog values have deadlines too,
        // but two source values can legitimately fall between candidate polls.
        let mask = u128::from(value.buttons.0)
            | u128::from(value.left != Stick::NEUTRAL) << 64
            | u128::from(value.right != Stick::NEUTRAL) << 65;
        let mut must_sample = 0;
        if strict {
            let mut changes = last ^ mask;
            while changes != 0 {
                let bit = changes.trailing_zeros() as usize;
                must_sample = must_sample.max(begins[bit]);
                begins[bit] = states.len() + 1;
                changes &= changes - 1;
            }
            last = mask;
        }
        states.push(State {
            index,
            deadline_ns,
            value,
            must_sample,
        });
    }
    if states.last().is_none_or(|last| last.value != NEUTRAL) {
        return Err("replay leg must end neutral".into());
    }
    Ok(Some((
        number,
        Leg {
            end_ns,
            states,
            next: 0,
            sampled: 0,
            must_sample_at_end: begins.into_iter().max().unwrap_or(0),
        },
    )))
}
