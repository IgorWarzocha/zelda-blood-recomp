//! Partition the already-selected storage views by their original C0 operands.
use super::*;

impl Descriptors<CheckedView> {
    pub(super) fn storage_slots(
        &self,
        analysis: &n::Analysis,
        words: &[Option<u32>],
        declarations: &[n::ImageBinding],
        slots: &mut [Option<Group<CheckedView>>],
    ) -> bool {
        for (slot, want) in declarations
            .iter()
            .enumerate()
            .filter(|(_, b)| b.kind == n::ImageKind::Storage)
        {
            let mut selected = None;
            let mut elements = Rows::narrow();
            for pc in &want.instructions {
                let Ok(i) = analysis.images.binary_search_by_key(pc, |u| u.instruction) else {
                    return false;
                };
                let Some(id) = words[i] else { return false };
                let mut candidates = self.images.iter().filter(|g| {
                    g.declaration.kind == n::ImageKind::Storage
                        && g.declaration.instructions.binary_search(pc).is_ok()
                });
                let Some(group) = candidates.next() else {
                    return false;
                };
                let class = group.class;
                if candidates.next().is_some()
                    || group.null
                    || class.shape != want.shape
                    || class.component != want.component
                    || class.arrayed != want.arrayed
                    || class.multisampled
                    || class.depth
                    || class.texel_swizzle != want.texel_swizzle
                {
                    return false;
                }
                // Storage lookup compares the complete handle, unlike a
                // sampled lookup. Never turn a previously faulting high bit
                // into a valid truncated TIC or invent a null storage view.
                let Some((view @ CheckedView::Image(_), access)) = group.elements.get(&id) else {
                    return false;
                };
                let used = analysis.images[i].access;
                if access & used != used {
                    return false;
                }
                elements.insert(id, used, view);
                selected = Some(class);
            }
            if elements.len() != 1 {
                return false;
            }
            slots[slot] = Some(Group {
                declaration: want.clone(),
                class: selected.unwrap(),
                elements,
                null: false,
                sampler_views: Default::default(),
            });
        }
        true
    }
}
