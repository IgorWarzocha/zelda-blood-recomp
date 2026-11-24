//! Source-selected metadata only. A nomination labels overlap, never byte authority.
use std::{
    collections::BTreeMap,
    fmt,
    ops::Range,
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

const MAX_WATCHES: usize = 128;
const MAX_EVENTS: usize = 16_384;
static SOURCES: LazyLock<Vec<[u8; 32]>> = LazyLock::new(|| {
    let Some(text) = std::env::var("ZELDA_NVN_INPUT_LINEAGE").ok() else {
        return Vec::new();
    };
    let parsed: Option<Vec<_>> = text
        .split(',')
        .map(|word| {
            let word = word.trim();
            if word.len() != 64 || !word.is_ascii() {
                return None;
            }
            let mut key = [0; 32];
            for (i, byte) in key.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&word[i * 2..i * 2 + 2], 16).ok()?;
            }
            Some(key)
        })
        .collect();
    match parsed {
        Some(keys) if !keys.is_empty() && keys.len() <= 16 => {
            eprintln!(
                "nvn.input_lineage configured sources={} input_authority={} event_limit={MAX_EVENTS} watch_limit={MAX_WATCHES}",
                keys.len(),
                nvn::input_authority_diagnostics()
            );
            keys
        }
        _ => {
            eprintln!("nvn.input_lineage disabled reason=expected-1-to-16-full-source-keys");
            Vec::new()
        }
    }
});
static EVENTS: AtomicUsize = AtomicUsize::new(0);
type Key = ([u8; 32], &'static str, usize, u64, u64);
static WATCHES: LazyLock<Mutex<BTreeMap<Key, u64>>> = LazyLock::new(|| Mutex::new(BTreeMap::new()));

pub(in crate::graphics) fn enabled() -> bool {
    !SOURCES.is_empty()
}
pub(in crate::graphics) fn selected(source: &[u8; 32]) -> bool {
    SOURCES.contains(source)
}
pub(in crate::graphics) fn hex(source: &[u8; 32]) -> String {
    source.iter().map(|b| format!("{b:02x}")).collect()
}

pub(in crate::graphics) fn emit(kind: &str, detail: fmt::Arguments<'_>) {
    let n = EVENTS.fetch_add(1, Ordering::Relaxed);
    if n == MAX_EVENTS {
        eprintln!("nvn.input_lineage truncated=1 limit={MAX_EVENTS}");
    }
    if n < MAX_EVENTS {
        let ns = platform::time::now_ns().unwrap_or(0);
        eprintln!("nvn.input_lineage kind={kind} ns={ns} {detail}");
    }
}

pub(in crate::graphics) fn binding(
    source: [u8; 32],
    role: &'static str,
    slot: usize,
    start: u64,
    bytes: u64,
) {
    if bytes == 0 {
        return;
    }
    let Some(end) = start.checked_add(bytes) else {
        return;
    };
    let mut watches = WATCHES.lock().unwrap();
    let key = (source, role, slot, start, end);
    if watches.contains_key(&key) {
        return;
    }
    if watches.len() == MAX_WATCHES {
        emit(
            "binding-decline",
            format_args!("reason=watch-budget source={} slot={slot}", hex(&source)),
        );
        return;
    }
    let id = watches.len() as u64 + 1;
    watches.insert(key, id);
    drop(watches);
    emit(
        "binding",
        format_args!(
            "watch={id} source={} role={role} slot={slot} caller={start:#x} bytes={bytes} payload_limit=4096",
            hex(&source)
        ),
    );
}

#[derive(Clone)]
pub(in crate::graphics::guest_memory) struct Projection {
    pub watch: u64,
    pub pool: u64,
    pub caller: u64,
    pub cpu: Range<u64>,
    pub read: bool,
    pub write: bool,
}

pub(in crate::graphics::guest_memory) fn project(
    pool: u64,
    caller: Range<u64>,
    cpu: u64,
    read: bool,
    write: bool,
) -> Vec<Projection> {
    if !enabled() {
        return Vec::new();
    }
    WATCHES
        .lock()
        .unwrap()
        .iter()
        .filter_map(|((_, _, _, start, end), &watch)| {
            // Only bounded parameter blocks are byte-traced. Larger admitted
            // bindings remain named above and cannot silently exhaust the probe.
            if end - start > 4096 {
                return None;
            }
            let first = (*start).max(caller.start);
            let last = (*end).min(caller.end);
            (first < last).then(|| Projection {
                watch,
                pool,
                caller: first,
                cpu: cpu + first - caller.start..cpu + last - caller.start,
                read,
                write,
            })
        })
        .collect()
}
