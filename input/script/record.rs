//! Write the merged sample back as script lines.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::{Mutex, OnceLock};

use super::Clock;
use super::button_name;
use crate::map::{Action, NpadButtons, Stick};

const STEP: i32 = 2048;

struct Record {
    file: Option<BufWriter<File>>,
    down: [u64; 16],
    down_world: [i64; 16],
    stick_from: [u64; 2],
    stick_world: [i64; 2],
    stick: [Stick; 2],
    last_world: i64,
    last_ticks: u64,
    on: bool,
}

pub fn apply(buttons: NpadButtons, left: Stick, right: Stick, clock: Clock) {
    let mut record = lock();
    if !record.on && record.file.is_none() && !record.opened() {
        return;
    }
    record.note(buttons, left, right, clock);
}

pub fn flush_open() {
    let mut record = lock();
    let clock = Clock {
        frames: 0,
        ticks: record.last_ticks.saturating_add(1),
        world_us: record.last_world,
    };
    record.flush_held(clock);
}

fn lock() -> std::sync::MutexGuard<'static, Record> {
    static RECORD: OnceLock<Mutex<Record>> = OnceLock::new();
    RECORD
        .get_or_init(|| Mutex::new(Record::new()))
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

impl Record {
    fn new() -> Self {
        Self {
            file: None,
            down: [0; 16],
            down_world: [-1; 16],
            stick_from: [0; 2],
            stick_world: [-1; 2],
            stick: [Stick::NEUTRAL; 2],
            last_world: -1,
            last_ticks: 0,
            on: false,
        }
    }

    fn opened(&mut self) -> bool {
        self.on = true;
        let Some(path) = crate::envset::get("INPUT_RECORD") else {
            return false;
        };
        match File::create(&path) {
            Ok(file) => {
                let mut writer = BufWriter::new(file);
                let _ = writeln!(
                    writer,
                    "# Recorded input (TOTK_INPUT_RECORD); frame = 60 Hz ticks of game time, @ms = world clock."
                );
                self.file = Some(writer);
                eprintln!("input: recording to {path}");
                register_exit();
                true
            }
            Err(_) => {
                eprintln!("input: cannot open TOTK_INPUT_RECORD {path}");
                false
            }
        }
    }

    fn note(&mut self, buttons: NpadButtons, left: Stick, right: Stick, clock: Clock) {
        if self.file.is_none() {
            return;
        }
        self.cut_at_world_start(clock);
        self.last_world = clock.world_us;
        self.last_ticks = clock.ticks;
        self.buttons(buttons, clock);
        self.sticks([left, right], clock);
    }

    fn cut_at_world_start(&mut self, clock: Clock) {
        if clock.world_us < 0 || self.last_world >= 0 {
            return;
        }
        for index in 0..16 {
            if self.down[index] != 0 {
                self.line(
                    self.down[index] - 1,
                    -1,
                    clock.with_world(-1),
                    button_name(index),
                );
                self.down[index] = clock.ticks + 1;
                self.down_world[index] = clock.world_us;
            }
        }
        for side in 0..2 {
            if self.stick_from[side] != 0 {
                self.finish_stick(side, clock.with_world(-1));
                self.stick_from[side] = clock.ticks + 1;
                self.stick_world[side] = clock.world_us;
            }
        }
    }

    fn buttons(&mut self, buttons: NpadButtons, clock: Clock) {
        for index in 0..16 {
            let Some(action) = Action::from_raw(index as u8) else {
                continue;
            };
            let held = buttons.contains(action);
            if held && self.down[index] == 0 {
                self.down[index] = clock.ticks + 1;
                self.down_world[index] = clock.world_us;
            } else if !held && self.down[index] != 0 {
                self.line(
                    self.down[index] - 1,
                    self.down_world[index],
                    clock,
                    button_name(index),
                );
                self.down[index] = 0;
            }
        }
    }

    fn sticks(&mut self, sticks: [Stick; 2], clock: Clock) {
        for side in 0..2 {
            let current = sticks[side];
            let previous = self.stick[side];
            let moved = (current.x - previous.x).abs() > STEP
                || (current.y - previous.y).abs() > STEP
                || neutral(current) != neutral(previous);
            if !moved {
                continue;
            }
            if self.stick_from[side] != 0 {
                self.finish_stick(side, clock);
            }
            self.stick[side] = current;
            if !neutral(current) {
                self.stick_from[side] = clock.ticks + 1;
                self.stick_world[side] = clock.world_us;
            }
        }
    }

    fn finish_stick(&mut self, side: usize, clock: Clock) {
        let stick = self.stick[side];
        let name = if side == 0 { "LSTICK" } else { "RSTICK" };
        self.line(
            self.stick_from[side] - 1,
            self.stick_world[side],
            clock,
            &format!("{name} {} {}", stick.x, stick.y),
        );
        self.stick_from[side] = 0;
    }

    fn flush_held(&mut self, clock: Clock) {
        for index in 0..16 {
            if self.down[index] != 0 {
                self.line(
                    self.down[index] - 1,
                    self.down_world[index],
                    clock,
                    button_name(index),
                );
                self.down[index] = 0;
            }
        }
        for side in 0..2 {
            if self.stick_from[side] != 0 {
                self.finish_stick(side, clock);
            }
        }
        if let Some(file) = self.file.as_mut() {
            let _ = file.flush();
        }
    }

    fn line(&mut self, from: u64, from_world: i64, clock: Clock, what: &str) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        if from_world >= 0 && clock.world_us >= from_world {
            let hold = if clock.world_us > from_world {
                clock.world_us - from_world
            } else {
                1000
            };
            let _ = writeln!(
                file,
                "@{:.1} {what} {:.1}",
                from_world as f64 / 1000.0,
                hold as f64 / 1000.0
            );
        } else {
            let hold = if clock.ticks > from {
                clock.ticks - from
            } else {
                1
            };
            let _ = writeln!(file, "{from} {what} {hold}");
        }
        let _ = file.flush();
    }
}

fn neutral(stick: Stick) -> bool {
    stick.x == 0 && stick.y == 0
}

impl Clock {
    fn with_world(self, world_us: i64) -> Self {
        Self { world_us, ..self }
    }
}

fn register_exit() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        unsafe extern "C" {
            fn atexit(cb: unsafe extern "C" fn()) -> i32;
        }
        unsafe extern "C" fn flush() {
            flush_open();
        }
        unsafe {
            atexit(flush);
        }
    });
}
