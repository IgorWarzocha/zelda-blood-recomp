//! A retained original recorder can accept an allocation-free immediate write.
use super::RecorderOwner;
use crate::graphics::guest_commands::{bindings, graphics};
use std::sync::{Arc, TryLockError};

#[derive(Clone, Copy)]
enum Kind {
    Binding(bindings::scalar::Kind),
    Graphics(graphics::scalar::Kind),
}

#[derive(Clone, Copy)]
pub(in crate::graphics) struct ScalarOperation(Kind);

#[derive(Clone, Copy)]
pub(crate) enum Decline {
    Contended,
    Retired,
    Capacity,
    Arguments,
    Shared,
}

impl ScalarOperation {
    pub(in crate::graphics) fn named(name: &str) -> Option<Self> {
        bindings::scalar::Kind::named(name)
            .map(|kind| Self(Kind::Binding(kind)))
            .or_else(|| graphics::scalar::Kind::named(name).map(|kind| Self(Kind::Graphics(kind))))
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
        if !buffer.can_charge(16) {
            return Err(Decline::Capacity);
        }
        let used = buffer
            .command_used
            .checked_add(16)
            .ok_or(Decline::Capacity)?;
        let list = buffer.open.as_mut().ok_or(Decline::Retired)?;
        let bytes = list
            .command_bytes
            .checked_add(16)
            .ok_or(Decline::Capacity)?;
        // All argument, capacity and COW checks precede the first write.
        // A decline returns to the unchanged normal validation/refill route.
        match self.0 {
            Kind::Binding(kind) => {
                let write = kind.decode(x).map_err(|_| Decline::Arguments)?;
                let registers = Arc::get_mut(&mut list.context.registers).ok_or(Decline::Shared)?;
                if !write.ready(registers) {
                    return Err(Decline::Shared);
                }
                write.apply(registers);
            }
            Kind::Graphics(kind) => {
                let write = kind.decode(x).map_err(|_| Decline::Arguments)?;
                let graphics = Arc::get_mut(&mut list.context.graphics).ok_or(Decline::Shared)?;
                write.apply(graphics);
            }
        }
        list.command_bytes = bytes;
        buffer.command_used = used;
        recorder.note_local(false, true);
        Ok(())
    }
}
