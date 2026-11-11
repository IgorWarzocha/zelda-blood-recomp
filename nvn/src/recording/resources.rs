//! Resource identities retained by live recordings and private in-flight copies.
use super::Recordings;
use crate::record::{Body, CommandHandle, Error};
use std::collections::HashSet;

pub fn texture_references(records: &[Body], retained: &mut HashSet<u64>) {
    for body in records {
        match body {
            Body::SetRt(targets) => {
                for texture in targets.color.iter().flatten().chain(targets.depth.iter()) {
                    retained.insert(texture.serial.value());
                }
            }
            Body::CopyB2T(copy) => {
                retained.insert(copy.texture.value());
            }
            Body::CopyT2B(copy) => {
                retained.insert(copy.texture.value());
            }
            Body::CopyT2T(copy) => {
                retained.extend([copy.src.value(), copy.dst.value()]);
            }
            Body::ClearTex(clear) => {
                retained.insert(clear.texture.value());
            }
            Body::BindVrsImage(bind) if bind.texture.value() != 0 => {
                retained.insert(bind.texture.value());
            }
            _ => {}
        }
    }
}

impl Recordings {
    /// Retire the guest handle now, retaining a submitted private copy until
    /// its actual replay frontier has passed. CallCommands is already flat.
    pub fn retire(&self, handle: CommandHandle) -> Result<(), Error> {
        let mut inner = self.lock();
        let slot = inner.slots.get_mut(&handle.value()).ok_or(Error::NotLive)?;
        if !slot.live {
            return Err(Error::NotLive);
        }
        slot.live = false;
        if slot.used_at > self.replayed() {
            inner.zombies.push(handle.value());
        } else {
            inner.slots.remove(&handle.value());
        }
        Ok(())
    }
}
