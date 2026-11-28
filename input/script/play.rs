//! Parse a timed input script and apply it to each poll.

use super::{Clock, action_of};
use super::live::live_apply;
use crate::map::{Action, NpadButtons, Stick};

#[derive(Debug)]
pub struct Script {
    events: Vec<Event>,
    mixed: bool,
    loaded: bool,
}

impl Script {
    pub fn new() -> Self {
        Self {
            events: Vec::new(),
            mixed: false,
            loaded: false,
        }
    }

    pub fn apply(
        &mut self,
        buttons: &mut NpadButtons,
        left: &mut Stick,
        right: &mut Stick,
        clock: Clock,
    ) {
        live_apply(buttons, left, right);
        self.load_env();
        for event in &mut self.events {
            if !event_active(event, self.mixed, clock) {
                continue;
            }
            log_once(event, clock);
            if let Some(left_stick) = event.stick {
                let stick = if left_stick { &mut *left } else { &mut *right };
                *stick = Stick {
                    x: event.x,
                    y: event.y,
                };
            } else if let Some(action) = event.button {
                *buttons = buttons.union(NpadButtons::bit(action));
            }
        }
    }

    fn load_env(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let Some(path) = crate::envset::get("INPUT_SCRIPT") else {
            return;
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let Parsed { events, mixed } = parse(&text);
                eprintln!("input: script {path}, {} events", events.len());
                self.events = events;
                self.mixed = mixed;
            }
            Err(_) => eprintln!("input: cannot open TOTK_INPUT_SCRIPT {path}"),
        }
    }
}

fn event_active(event: &mut Event, mixed: bool, clock: Clock) -> bool {
    if event.timed && clock.world_us < 0 || !event.timed && mixed && clock.world_us >= 0 {
        return false;
    }
    let now = if event.timed {
        clock.world_us as u64
    } else {
        clock.ticks
    };
    let finished = now >= event.at.saturating_add(event.hold);
    if now < event.at || (finished && (event.logged || !event.timed)) {
        return false;
    }
    !finished || !event.logged
}

fn log_once(event: &mut Event, clock: Clock) {
    if event.logged {
        return;
    }
    event.logged = true;
    if event.timed {
        eprintln!(
            "input: script frame {} at {:.1} ms: {}",
            clock.frames,
            clock.world_us as f64 / 1000.0,
            event.text
        );
    } else {
        eprintln!(
            "input: script frame {} tick {}: {}",
            clock.frames, clock.ticks, event.text
        );
    }
}

// `@` times a line in milliseconds; otherwise it is a 60 Hz tick.
const DEFAULT_HOLD_TICKS: u64 = 4;
const DEFAULT_HOLD_US: u64 = 66_667;

#[derive(Clone, Debug)]
struct Event {
    at: u64,
    hold: u64,
    timed: bool,
    button: Option<Action>,
    stick: Option<bool>,
    x: i32,
    y: i32,
    text: String,
    logged: bool,
}

#[derive(Debug)]
struct Parsed {
    events: Vec<Event>,
    mixed: bool,
}

fn parse(text: &str) -> Parsed {
    let mut events = Vec::new();
    let mut mixed = false;
    for (line_no, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(event) = one_line(line, line_no + 1) {
            mixed |= event.timed;
            events.push(event);
        }
    }
    Parsed { events, mixed }
}

fn one_line(line: &str, line_no: usize) -> Option<Event> {
    let timed = line.starts_with('@');
    let mut parts = line[usize::from(timed)..].split_whitespace();
    let at: f64 = parts.next()?.parse().ok()?;
    if at < 0.0 {
        return None;
    }
    let name = parts.next()?;
    let unit = if timed { 1000.0 } else { 1.0 };
    let mut event = Event {
        at: (at * unit + 0.5) as u64,
        hold: if timed {
            DEFAULT_HOLD_US
        } else {
            DEFAULT_HOLD_TICKS
        },
        timed,
        button: None,
        stick: None,
        x: 0,
        y: 0,
        text: String::new(),
        logged: false,
    };
    if name.eq_ignore_ascii_case("LSTICK") || name.eq_ignore_ascii_case("RSTICK") {
        let x: i32 = parts.next()?.parse().ok()?;
        let y: i32 = parts.next()?.parse().ok()?;
        if let Some(hold) = parts.next().and_then(|text| text.parse::<f64>().ok()) {
            if hold > 0.0 {
                event.hold = (hold * unit + 0.5) as u64;
            }
        }
        event.stick = Some(name.to_ascii_uppercase().starts_with('L'));
        event.x = x;
        event.y = y;
        event.text = format!("{} {x} {y}", name.to_ascii_uppercase());
    } else {
        let action = action_of(name).or_else(|| {
            eprintln!("input: script line {line_no}: unknown button {name}");
            None
        })?;
        if let Some(hold) = parts.next().and_then(|text| text.parse::<f64>().ok()) {
            if hold > 0.0 {
                event.hold = (hold * unit + 0.5) as u64;
            }
        }
        event.button = Some(action);
        event.text = crate::map::action_name(action).unwrap_or("A").to_string();
    }
    Some(event)
}
