//! Device window/depth modes are consumed by actual rasterization, not just
//! stored for getters. The compiler's upper-left FragCoord contract remains
//! explicit when the guest requests the other fragment origin.
use super::{Error, Executor, state::Snapshot};
use crate::record::Viewport;
use vk::graphics::api as v;

impl Executor {
    pub(super) fn device_viewport(&self, viewport: Viewport, area: v::Rect2D) -> v::Viewport {
        v::Viewport {
            x: viewport.x,
            y: if self.window_origin_upper {
                viewport.y + viewport.height
            } else {
                area.extent.height as f32 - viewport.y
            },
            width: viewport.width,
            height: -viewport.height,
            min_depth: viewport.near,
            max_depth: viewport.far,
        }
    }

    pub(super) fn device_scissor(
        &self,
        state: &Snapshot,
        area: v::Rect2D,
    ) -> Result<v::Rect2D, Error> {
        let mut snapshot = state.clone();
        if !self.window_origin_upper {
            if let Some(scissor) = &mut snapshot.scissor {
                scissor.y = i32::try_from(
                    i64::from(area.extent.height)
                        - i64::from(scissor.y)
                        - i64::from(scissor.height),
                )
                .map_err(|_| Error::Argument)?;
            }
        }
        super::draw::scissor(&snapshot, area)
    }

    pub(super) fn device_fragment_origin(&self, words: &[u32]) -> Result<(), Error> {
        if self.window_origin_upper {
            return Ok(());
        }
        fragment_origin(words)
    }
}

pub(super) fn fragment_origin(words: &[u32]) -> Result<(), Error> {
    let mut at = 5;
    while at < words.len() {
        let count = (words[at] >> 16) as usize;
        if count == 0 || at + count > words.len() {
            return Err(Error::Argument);
        }
        if words[at] & 0xffff == 71 && count == 4 && words[at + 2] == 11 && words[at + 3] == 15 {
            return Err(Error::Unsupported(
                "lower-left fragment coordinates require a matching native compiler contract"
                    .into(),
            ));
        }
        at += count;
    }
    Ok(())
}
