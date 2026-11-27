//! One reversible trial on a repeatedly reused, complete cached direct seed.
//! A nomination is not a receipt. Only the original ordered seed can publish
//! the stamp returned by the memory owner.
use super::*;
use std::sync::LazyLock;

pub(super) const MAX_PROMOTED_BYTES: u64 = 8 << 20;
const MIN_BYTES: u64 = 4 << 20;
const CLEAN_USES: u32 = 64;

static ENABLED: LazyLock<bool> = LazyLock::new(|| {
    std::env::var_os("ZELDA_NVN_RAW_SEED_FIRST_WRITE").as_deref() == Some("1".as_ref())
});

pub(super) fn enabled() -> bool {
    *ENABLED
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Key {
    pool: u64,
    start: u64,
    end: u64,
}

impl Key {
    pub(super) fn select(pool: &Pool, range: &Range<u64>) -> Option<Self> {
        let bytes = range.end - range.start;
        if !(MIN_BYTES..=MAX_PROMOTED_BYTES).contains(&bytes)
            || !range.start.is_multiple_of(PAGE_SIZE)
            || pool.source != Some(range.start)
            || pool.size != bytes.next_multiple_of(PAGE_SIZE)
            || !pool.direct_cached_seed()
        {
            return None;
        }
        Some(Self {
            pool: pool.serial,
            start: range.start,
            end: range.end,
        })
    }

    pub(super) fn pages(self) -> u64 {
        (self.end - self.start).div_ceil(PAGE_SIZE)
    }
}

#[derive(Default)]
pub(super) enum Trial {
    #[default]
    Searching,
    Candidate(Key, u32),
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

    pub(super) fn try_promote(&mut self, key: Key) -> bool {
        if matches!(self, Self::Candidate(current, uses) if *current == key && *uses >= CLEAN_USES)
        {
            // One optional allocation attempt, even if the memory owner
            // declines. Do not reintroduce periodic upload reservation work.
            *self = Self::Stopped;
            return true;
        }
        false
    }

    pub(super) fn observe(&mut self, key: Key, clean: bool) {
        match self {
            Self::Promoted(_) | Self::Stopped => {}
            Self::Candidate(current, uses) if *current == key && clean => *uses += 1,
            _ => *self = Self::Candidate(key, u32::from(clean)),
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
}
