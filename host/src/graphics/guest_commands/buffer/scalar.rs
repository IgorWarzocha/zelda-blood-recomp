//! Original accepted integer setters accumulate in one bounded recorder segment.
use super::{BootFault, Buffer, Call, Context, RecorderOwner};
use crate::graphics::guest_commands::{arguments::Invalid, bindings, graphics};
use std::sync::{Arc, TryLockError};

#[derive(Clone, Copy)]
enum Kind {
    Binding(bindings::scalar::Kind),
    Graphics(graphics::scalar::Kind),
}

#[derive(Clone, Copy)]
pub(in crate::graphics) struct ScalarOperation(Kind);

enum Write {
    Binding(bindings::scalar::Write),
    Graphics(graphics::scalar::Write),
}

const SEGMENT: usize = 32;
const BYTES: u64 = 16;

pub(super) struct Segment {
    writes: Box<[Option<Write>; SEGMENT]>,
    len: usize,
}

impl Segment {
    pub(super) fn new() -> Self {
        Self {
            writes: Box::new(std::array::from_fn(|_| None)),
            len: 0,
        }
    }

    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn full(&self) -> bool {
        self.len == SEGMENT
    }

    fn push(&mut self, write: Write) {
        self.writes[self.len] = Some(write);
        self.len += 1;
    }

    fn apply(&mut self, context: &mut Context) {
        if self.len == 0 {
            return;
        }
        // Obtain each COW owner at most once, skipping Arc::make_mut entirely
        // when every buffered write is already reflected in the current state.
        let (mut register_owner, mut graphics_owner) =
            (Some(&mut context.registers), Some(&mut context.graphics));
        let (mut registers, mut graphics) = (None, None);
        for write in &mut self.writes[..self.len] {
            match write.take().unwrap() {
                Write::Binding(write) => {
                    if let Some(regs) = registers.as_deref_mut() {
                        write.apply(regs);
                    } else {
                        let owner = register_owner.as_deref().unwrap();
                        if !write.matches(owner) {
                            let regs = Arc::make_mut(register_owner.take().unwrap());
                            write.apply(regs);
                            registers = Some(regs);
                        }
                    }
                }
                Write::Graphics(write) => {
                    if let Some(gfx) = graphics.as_deref_mut() {
                        write.apply(gfx);
                    } else {
                        let owner = graphics_owner.as_deref().unwrap();
                        if !write.matches(owner) {
                            let gfx = Arc::make_mut(graphics_owner.take().unwrap());
                            write.apply(gfx);
                            graphics = Some(gfx);
                        }
                    }
                }
            }
        }
        self.len = 0;
    }
}

impl Buffer {
    pub(super) fn settle_scalars(&mut self) {
        if let Some(draft) = &mut self.open {
            self.scalars.apply(&mut draft.context);
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Decline {
    Contended,
    NoCurrent,
    DifferentCurrent,
    Retired,
    Closed,
    Capacity,
    Arguments,
    SegmentFull,
}

impl ScalarOperation {
    pub(in crate::graphics) const fn named(name: &str) -> Option<Self> {
        if let Some(kind) = bindings::scalar::Kind::named(name) {
            return Some(Self(Kind::Binding(kind)));
        }
        if let Some(kind) = graphics::scalar::Kind::named(name) {
            return Some(Self(Kind::Graphics(kind)));
        }
        None
    }

    fn decode(self, x: &[u64; 32]) -> Result<Write, Invalid> {
        match self.0 {
            Kind::Binding(kind) => kind.decode(x).map(Write::Binding),
            Kind::Graphics(kind) => kind.decode(x).map(Write::Graphics),
        }
    }

    pub(super) fn record(self, buffer: &mut Buffer, call: &mut Call<'_>) -> Result<(), BootFault> {
        buffer.list()?;
        let write = self.decode(&call.cpu.x).map_err(Invalid::fault)?;
        if !buffer.can_charge(BYTES) {
            return buffer.refill_command(call, BYTES);
        }
        buffer.charge(BYTES)?;
        if buffer.scalars.full() {
            buffer.settle_scalars();
        }
        buffer.scalars.push(write);
        Ok(())
    }

    /// The caller retains this strong incarnation across calls. Neither a
    /// decline nor completion releases it under the guest FP environment.
    pub(in crate::graphics) fn apply(
        self,
        owner: &RecorderOwner,
        x: &[u64; 32],
    ) -> Result<(), Decline> {
        let mut recorder = match owner.state().try_lock() {
            Ok(recorder) => recorder,
            Err(TryLockError::WouldBlock | TryLockError::Poisoned(_)) => {
                return Err(Decline::Contended);
            }
        };
        if !owner.registered() {
            return Err(Decline::Retired);
        }
        let buffer = recorder.buffer.as_mut().ok_or(Decline::Retired)?;
        if !buffer.can_charge(BYTES) {
            return Err(Decline::Capacity);
        }
        let used = buffer
            .command_used
            .checked_add(BYTES)
            .ok_or(Decline::Capacity)?;
        let list = buffer.open.as_mut().ok_or(Decline::Closed)?;
        let bytes = list
            .command_bytes
            .checked_add(BYTES)
            .ok_or(Decline::Capacity)?;
        if buffer.scalars.full() {
            return Err(Decline::SegmentFull);
        }
        // Recording the typed write is the side effect. The bounded segment
        // cannot allocate, read memory, or dispose of a retained graph here.
        let write = self.decode(x).map_err(|_| Decline::Arguments)?;
        buffer.scalars.push(write);
        list.command_bytes = bytes;
        buffer.command_used = used;
        recorder.note_local(false, true);
        Ok(())
    }
}
