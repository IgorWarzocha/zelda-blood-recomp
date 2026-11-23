//! Exact ordered snapshots; the accepted fault tail owns CPU visibility.
use super::*;
use crate::{Recorder, commands::Op};
use std::{
    path::PathBuf,
    sync::{
        LazyLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

static TRIGGER: LazyLock<Option<PathBuf>> =
    LazyLock::new(|| std::env::var_os("ZELDA_NVN_ARGUMENT_TRIGGER").map(PathBuf::from));
static COMPUTE: AtomicU64 = AtomicU64::new(0);
static MESH: AtomicU64 = AtomicU64::new(0);
const LIMIT: u64 = 120;
const BYTES: u64 = 24;
const MAGIC: u32 = 0x4152_4753;

pub fn argument_probe_enabled() -> bool {
    TRIGGER.is_some() || super::dispatch::enabled()
}

pub fn argument_probe_active() -> bool {
    (COMPUTE.load(Ordering::Relaxed) < LIMIT || MESH.load(Ordering::Relaxed) < LIMIT)
        && TRIGGER.as_ref().is_some_and(|path| path.is_file())
}

pub(crate) struct Arguments {
    pub span: Span,
    ordinal: u64,
    label: String,
    input: (u64, u64, usize),
    guest: Option<(u64, u64, usize)>,
    reported: AtomicBool,
}

impl Recorder<'_> {
    /// Called at the original ordered operation. Does not submit or wait.
    pub fn probe_arguments(
        &mut self,
        label: String,
        input: &PhysicalSlice,
        guest: Option<&PhysicalSlice>,
        mesh: bool,
    ) -> Result<(), Error> {
        if !argument_probe_active() {
            return Ok(());
        }
        let (counter, class) = if mesh {
            (&MESH, "mesh")
        } else {
            (&COMPUTE, "compute")
        };
        let Ok(ordinal) = counter.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            (n < LIMIT).then_some(n + 1)
        }) else {
            return Ok(());
        };
        if ordinal == 0 {
            eprintln!("nvn.argument_probe armed class={class} limit={LIMIT}");
        }
        if ordinal + 1 == LIMIT {
            eprintln!("nvn.argument_probe recording_limit={LIMIT} class={class}");
        }
        if input.size() != 12 || guest.is_some_and(|s| s.size() != 8) {
            return Err(Error::Invalid("argument probe extent"));
        }
        let span = Span {
            buffer: Buffer::new(self.ctx, BYTES, false)?,
            offset: 0,
            len: BYTES,
        };
        let private = PhysicalSlice::private(span.clone(), true);
        self.copy_physical(input, &private, 12)?;
        if let Some(guest) = guest {
            self.copy_physical(guest, &private.slice(12, 8)?, 8)?;
        } else {
            self.clear_physical(&private.slice(12, 8)?, 0)?;
        }
        self.clear_physical(&private.slice(20, 4)?, MAGIC)?;
        let identity = |s: &PhysicalSlice| {
            (
                s.address(),
                s.span.offset,
                s.allocation_witness().identity(),
            )
        };
        self.ops
            .push(Op::HostRead(Release::Arguments(Arc::new(Arguments {
                span,
                ordinal: 2 * ordinal + u64::from(mesh),
                label,
                input: identity(input),
                guest: guest.map(identity),
                reported: AtomicBool::new(false),
            }))));
        Ok(())
    }
}

impl Arguments {
    pub(crate) fn report(&self, batch: u64, occurrences: usize, words: [u32; 6]) {
        if words[5] != MAGIC || occurrences != 1 {
            eprintln!(
                "nvn.argument_probe unavailable batch={batch} sample={} occurrences={occurrences} marker={:x}",
                self.ordinal, words[5]
            );
            return;
        }
        if self.reported.swap(true, Ordering::Relaxed) {
            return;
        }
        eprintln!(
            "nvn.argument_probe batch={batch} sample={} input={:x?} words={:?} guest_1d={:x?} guest_words={:?} {}",
            self.ordinal,
            self.input,
            &words[..3],
            self.guest,
            self.guest.map(|_| [words[3], words[4]]),
            self.label,
        );
    }
}
