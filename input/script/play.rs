//! Apply a parsed script to one poll.

use super::Clock;
use super::live::live_apply;
use super::parse::{Event, Parsed, parse};
use crate::map::{NpadButtons, Stick};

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::Action;

    fn clock(ticks: u64, world_us: i64) -> Clock {
        Clock {
            frames: ticks,
            ticks,
            world_us,
        }
    }

    #[test]
    fn untimed_hold_ends_on_schedule() {
        let mut script = Script::new();
        script.loaded = true;
        script.events = parse("10 A 4\n").events;
        let mut buttons = NpadButtons(0);
        let mut left = Stick::NEUTRAL;
        let mut right = Stick::NEUTRAL;
        script.apply(&mut buttons, &mut left, &mut right, clock(10, -1));
        assert!(buttons.contains(Action::A));
        buttons = NpadButtons(0);
        script.apply(&mut buttons, &mut left, &mut right, clock(14, -1));
        assert!(!buttons.contains(Action::A));
    }

    #[test]
    fn world_clock_retires_untimed_lines() {
        let mut script = Script::new();
        script.loaded = true;
        let parsed = parse("0 A 100\n@1000 B\n");
        script.events = parsed.events;
        script.mixed = parsed.mixed;
        let mut buttons = NpadButtons(0);
        let mut left = Stick::NEUTRAL;
        let mut right = Stick::NEUTRAL;
        script.apply(&mut buttons, &mut left, &mut right, clock(0, 1_000_000));
        assert!(!buttons.contains(Action::A));
        assert!(buttons.contains(Action::B));
    }
}
