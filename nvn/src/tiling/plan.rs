//! Select the conversion windows before acquiring shader masks or device scratch.
use super::{Region, islands, window::Window};
use std::ops::Range;

pub(super) struct Windows {
    pub rects: Vec<(Window, bool)>,
    pub island_envelope: u32,
    pub full_fallbacks: usize,
    pub decline: &'static str,
}

impl Windows {
    pub fn select(
        region: &Region,
        exact: &[Range<u64>],
        masked: bool,
        can_split: bool,
        texel_islands: bool,
    ) -> Self {
        let mut plan = Self {
            rects: Vec::with_capacity(region.chunks.len()),
            island_envelope: 0,
            full_fallbacks: 0,
            decline: "none",
        };
        for chunk in &region.chunks {
            let Some((window, partial)) = Window::select(region, chunk, exact, masked) else {
                continue;
            };
            if partial && can_split {
                match islands::windows(region, &window, exact, texel_islands) {
                    Ok(rects) => {
                        plan.island_envelope = window.size;
                        plan.rects.extend(rects.into_iter().map(|r| (r, false)));
                        continue;
                    }
                    Err(reason) => plan.decline = reason,
                }
            } else if partial {
                plan.decline = "masked_format_or_alignment";
            }
            plan.full_fallbacks += usize::from(partial && window.size == chunk.size);
            plan.rects.push((window, partial));
        }
        plan
    }

    pub fn masked(&self) -> bool {
        self.rects.iter().any(|(_, masked)| *masked)
    }

    pub fn islands(&self) -> usize {
        if self.island_envelope == 0 {
            0
        } else {
            self.rects.len()
        }
    }
}
