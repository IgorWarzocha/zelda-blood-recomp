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
    pub fn retire(&self, handle: CommandHandle) -> Result<(), Error> {
        let id = handle.value();
        let mut inner = self.lock();
        let slot = inner.slots.remove(&id).ok_or(Error::NotLive)?;
        if let Some(byte) = slot.control {
            let page = byte >> super::table::COPY_PAGE_SHIFT;
            let ids = inner.pages.get_mut(&page).expect("registered control byte");
            ids.retain(|&other| other != id);
            if ids.is_empty() {
                inner.pages.remove(&page);
            }
        }
        Ok(())
    }
}
