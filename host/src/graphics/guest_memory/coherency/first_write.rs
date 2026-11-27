//! One optional registration per run on an original cached direct seed.
//! A nomination is not a receipt. Only the original ordered seed can publish
//! the stamp returned by the memory owner.
use super::*;
use std::sync::LazyLock;

const CLEAN_USES: u32 = 64;

static MODE: LazyLock<Option<Mode>> = LazyLock::new(|| {
    let enabled = |name| std::env::var_os(name).as_deref() == Some("1".as_ref());
    if enabled("ZELDA_NVN_RAW_SEED_FIRST_WRITE_TAIL") {
        Some(Mode::Tail)
    } else {
        enabled("ZELDA_NVN_RAW_SEED_FIRST_WRITE").then_some(Mode::Whole)
    }
});

pub(super) fn mode() -> Option<Mode> {
    *MODE
}

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Whole,
    Tail,
}

impl Mode {
    pub(super) fn limit(self) -> u64 {
        match self {
            Self::Whole => 8 << 20,
            Self::Tail => 150 << 20,
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Key {
    pool: u64,
    start: u64,
    end: u64,
}

impl Key {
    pub(super) fn select(mode: Mode, pool: &Pool, range: &Range<u64>) -> Option<Self> {
        let base = pool.source?;
        let header_end = base.checked_add(PAGE_SIZE)?;
        let pool_end = base.checked_add(pool.size)?;
        let watch_end = range.end.checked_next_multiple_of(PAGE_SIZE)?;
        if !base.is_multiple_of(PAGE_SIZE) || watch_end != pool_end || !pool.direct_cached_seed() {
            return None;
        }
        let (start, minimum) = match mode {
            Mode::Whole if range.start == base => (base, 4 << 20),
            // The original hole must reach across the first page and end on
            // the pool's last page. Leave the header entirely unpromoted.
            Mode::Tail if base < range.start && range.start < header_end => (header_end, 64 << 20),
            _ => return None,
        };
        if range.end.checked_sub(start)? < minimum || watch_end.checked_sub(start)? > mode.limit() {
            return None;
        }
        Some(Self {
            pool: pool.serial,
            start,
            end: range.end,
        })
    }

    pub(super) fn range(self) -> Range<u64> {
        self.start..self.end
    }

    pub(super) fn pages(self) -> u64 {
        (self.end - self.start).div_ceil(PAGE_SIZE)
    }

    pub(super) fn has_writer(self, input_start: u64, writes: &[CpuSpan]) -> bool {
        let watch_end = self.start + self.pages() * PAGE_SIZE;
        writes.iter().any(|write| {
            write.range.start < watch_end && (input_start & !(PAGE_SIZE - 1)) < write.range.end
        })
    }
}

#[derive(Default)]
pub(super) enum Trial {
    #[default]
    Searching,
    Candidate {
        key: Key,
        clean: u32,
        header_changed: bool,
    },
    Stopped,
    Promoted(Key),
}

impl Trial {
    pub(super) fn can_check(&self) -> bool {
        !matches!(self, Self::Stopped)
    }

    pub(super) fn nominated(&self, key: Key) -> bool {
        matches!(self, Self::Promoted(current) if *current == key)
    }

    pub(super) fn try_promote(&mut self, mode: Mode, key: Key) -> bool {
        if matches!(self, Self::Candidate { key: current, clean, header_changed }
            if *current == key && *clean >= CLEAN_USES && (matches!(mode, Mode::Whole) || *header_changed))
        {
            // One optional allocation attempt, even if the memory owner
            // declines. Do not reintroduce periodic upload reservation work.
            *self = Self::Stopped;
            return true;
        }
        false
    }

    pub(super) fn observe(&mut self, key: Key, clean_tail: bool, changed_header: bool) {
        match self {
            Self::Promoted(_) | Self::Stopped => {}
            Self::Candidate {
                key: current,
                clean,
                header_changed,
            } if *current == key => {
                *clean = if clean_tail {
                    clean.saturating_add(1)
                } else {
                    0
                };
                *header_changed |= changed_header;
            }
            _ => {
                *self = Self::Candidate {
                    key,
                    clean: u32::from(clean_tail),
                    header_changed: changed_header,
                }
            }
        }
    }

    pub(super) fn retire(&mut self, pool: u64) {
        if matches!(self, Self::Promoted(key) if key.pool == pool) {
            *self = Self::Stopped;
            eprintln!("nvn: raw seed first-write trial pool={pool} result=retired");
            platform::frame_trace::event(
                "nvn_raw_seed_trial",
                format_args!("pool={pool} result=retired"),
            );
        }
    }

    pub(super) fn abandon(&mut self, pool: u64, reason: &'static str) {
        *self = Self::Stopped;
        eprintln!("nvn: raw seed first-write trial pool={pool} result={reason}");
        platform::frame_trace::event(
            "nvn_raw_seed_trial",
            format_args!("pool={pool} result={reason}"),
        );
    }
}
