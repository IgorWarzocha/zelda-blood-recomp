//! Script lines. `@` times a line in milliseconds; otherwise it is a 60 Hz tick.

use super::action_of;
use crate::map::Action;

const DEFAULT_HOLD_TICKS: u64 = 4;
const DEFAULT_HOLD_US: u64 = 66_667;

#[derive(Clone, Debug)]
pub struct Event {
    pub at: u64,
    pub hold: u64,
    pub timed: bool,
    pub button: Option<Action>,
    pub stick: Option<bool>,
    pub x: i32,
    pub y: i32,
    pub text: String,
    pub logged: bool,
}

#[derive(Debug)]
pub struct Parsed {
    pub events: Vec<Event>,
    pub mixed: bool,
}

pub fn parse(text: &str) -> Parsed {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_and_stick_axes_parse() {
        let parsed = parse("# note\n@0 LSTICK 1000 -200 10\n");
        assert!(parsed.mixed);
        assert_eq!(parsed.events.len(), 1);
        assert_eq!(parsed.events[0].x, 1000);
        assert_eq!(parsed.events[0].y, -200);
        assert!(parsed.events[0].stick == Some(true));
    }
}
