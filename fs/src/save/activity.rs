//! Why the host reports a save in progress.

/// A save file open for writing, or a dirty save younger than this, is busy.
///
/// The age is an unsigned difference, as in the C host: a timestamp ahead of
/// `now` is outside the window.
pub const BUSY_WINDOW_NS: u64 = 3_000_000_000;

/// Open writers and the last uncommitted change.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SaveActivity {
    pub writers: u32,
    pub dirty: bool,
    pub changed_at_ns: Option<u64>,
}

impl SaveActivity {
    pub fn is_busy(self, now_ns: u64) -> bool {
        if self.writers > 0 {
            return true;
        }
        match self.changed_at_ns {
            Some(then) if self.dirty => now_ns.wrapping_sub(then) < BUSY_WINDOW_NS,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_tracks_writers_and_the_three_second_window() {
        let idle = SaveActivity::default();
        assert!(!idle.is_busy(10));
        let writing = SaveActivity {
            writers: 1,
            dirty: false,
            changed_at_ns: None,
        };
        assert!(writing.is_busy(0));
        let dirty = SaveActivity {
            writers: 0,
            dirty: true,
            changed_at_ns: Some(1_000),
        };
        assert!(dirty.is_busy(1_000 + BUSY_WINDOW_NS - 1));
        assert!(!dirty.is_busy(1_000 + BUSY_WINDOW_NS));
        let unmarked = SaveActivity {
            writers: 0,
            dirty: true,
            changed_at_ns: None,
        };
        assert!(!unmarked.is_busy(0));
    }

    #[test]
    fn a_clock_step_backward_does_not_keep_the_save_busy() {
        let dirty = SaveActivity {
            writers: 0,
            dirty: true,
            changed_at_ns: Some(5_000),
        };
        assert!(!dirty.is_busy(1));
    }
}
