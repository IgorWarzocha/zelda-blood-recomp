//! Metadata from the original operation-local material selection.
use super::*;
use crate::graphics::guest_memory::texture::diagnostics;

const LIMIT: usize = 512;
struct Image {
    trace: diagnostics::TrackedImage,
    operation: usize,
    image: u64,
    region: Option<nvn::TextureRegion>,
    selected: bool,
    read: bool,
    write: bool,
}

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct MaterialImages {
    rows: Vec<Image>,
    truncated: bool,
}
impl MaterialImages {
    pub(in crate::graphics::guest_memory) fn observe(
        &mut self,
        operation: usize,
        image: u64,
        region: Option<nvn::TextureRegion>,
        selected: bool,
        read: bool,
        write: bool,
    ) {
        let Some(trace) = diagnostics::tracked(image) else {
            return;
        };
        if self.rows.len() == LIMIT {
            self.truncated = true;
            return;
        }
        self.rows.push(Image {
            trace,
            operation,
            image,
            region,
            selected,
            read,
            write,
        });
    }
    pub(in crate::graphics::guest_memory) fn retain_budget(&mut self) {
        self.rows.retain(|row| row.trace.claim_event(true));
    }
    pub(in crate::graphics::guest_memory) fn len(&self) -> usize {
        self.rows.len()
    }
    pub(in crate::graphics::guest_memory) fn truncated(&self) -> bool {
        self.truncated
    }
    pub(in crate::graphics::guest_memory) fn emit(self, receipt: u64, source: u64, gated: bool) {
        for row in self.rows {
            let region = row
                .region
                .map(|r| (r.level, r.layer, r.offset, r.extent, r.aspects.as_raw()));
            let selection = if row.selected {
                "qualified-surface"
            } else {
                "full-material"
            };
            emit(
                "accepted-material-image",
                format_args!(
                    "batch={receipt} source={source} operation={} image={:x} region={region:?} selection={selection} read={} may_write={} gpu_gated={}",
                    row.operation,
                    row.image,
                    u8::from(row.read),
                    u8::from(row.write),
                    u8::from(gated),
                ),
            );
        }
    }
}
