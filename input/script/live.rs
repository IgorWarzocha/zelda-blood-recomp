//! `TOTK_LIVE_INPUT`: one line of held buttons, reread every sixth poll.

use std::sync::{Mutex, OnceLock};

use crate::map::{NpadButtons, Stick};

pub fn live_apply(buttons: &mut NpadButtons, left: &mut Stick, right: &mut Stick) {
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    static CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    static HELD: Mutex<(NpadButtons, Stick, Stick)> =
        Mutex::new((NpadButtons(0), Stick::NEUTRAL, Stick::NEUTRAL));
    let Some(path) = PATH.get_or_init(|| std::env::var("TOTK_LIVE_INPUT").ok()) else {
        return;
    };
    if CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 6 == 0 {
        *lock(&HELD) = read_file(path);
    }
    let (bits, live_left, live_right) = *lock(&HELD);
    *buttons = buttons.union(bits);
    if live_left != Stick::NEUTRAL {
        *left = live_left;
    }
    if live_right != Stick::NEUTRAL {
        *right = live_right;
    }
}

fn read_file(path: &str) -> (NpadButtons, Stick, Stick) {
    let mut bits = NpadButtons(0);
    let mut left = Stick::NEUTRAL;
    let mut right = Stick::NEUTRAL;
    let Ok(text) = std::fs::read_to_string(path) else {
        return (bits, left, right);
    };
    let Some(line) = text.lines().next() else {
        return (bits, left, right);
    };
    let _ = parse_state(line, &mut bits, &mut left, &mut right);
    (bits, left, right)
}

/// Merge a line as before. Return whether every nonempty token was understood
/// so the prebuffered replay decoder can reject an incomplete state.
pub(super) fn parse_state(
    line: &str,
    bits: &mut NpadButtons,
    left: &mut Stick,
    right: &mut Stick,
) -> bool {
    let mut complete = true;
    for token in line.split([' ', ',', '\t', '\r']).filter(|s| !s.is_empty()) {
        if let Some((stick, rest)) = token.split_once(':').filter(|(name, _)| {
            name.eq_ignore_ascii_case("LSTICK") || name.eq_ignore_ascii_case("RSTICK")
        }) {
            if let Some((x, y)) = pair(rest) {
                let sample = Stick { x, y };
                if stick.eq_ignore_ascii_case("LSTICK") {
                    *left = sample;
                } else {
                    *right = sample;
                }
                continue;
            }
        } else if let Some(action) = super::action_of(token) {
            *bits = bits.union(NpadButtons::bit(action));
            continue;
        }
        complete = false;
    }
    complete
}

fn pair(text: &str) -> Option<(i32, i32)> {
    let (x, y) = text.split_once(':')?;
    Some((x.parse().ok()?, y.parse().ok()?))
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}
