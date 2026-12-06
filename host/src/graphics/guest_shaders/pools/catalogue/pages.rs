//! Classify only new original descriptor chunks; a new directory composes them.
use super::*;
use crate::graphics::{
    guest_memory::{TexturePage, TexturePageKey, TexturePageSource},
    guest_shaders::descriptors::RowPage,
};
use platform::fast_hash::FastHashMap;
use std::{collections::VecDeque, fmt};

struct Group {
    class: ImageClass,
    rows: Arc<RowPage<CheckedView>>,
}
struct Entry {
    source: TexturePageSource,
    groups: Arc<[Group]>,
}

#[derive(Default)]
pub(super) struct Pages {
    entries: FastHashMap<(TexturePageKey, bool), Entry>,
    order: VecDeque<(TexturePageKey, bool)>,
    built: u64,
    lent: u64,
    rows_built: u64,
    rows_lent: u64,
    expired: u64,
    next_cleanup: u64,
}

impl Pages {
    pub(super) fn compose(
        &mut self,
        pages: &[TexturePage],
        request: ViewRequest,
        records: &nvn::RecordingPool,
    ) -> Result<(Vec<products::Group>, usize), BootFault> {
        let array = request == ViewRequest::SampledArray2D;
        let cold: Vec<_> = pages
            .iter()
            .enumerate()
            .filter(|(_, page)| !self.entries.contains_key(&(page.key(), array)))
            .map(|(index, page)| (index, page.clone()))
            .collect();
        let cold = if cold.len() >= 8 {
            records
                .map_owned("typed-descriptor-pages", cold, 1, move |(index, page)| {
                    (index, page.source(), classify(&page, request))
                })
                .map_err(fault)?
        } else {
            cold.into_iter()
                .map(|(index, page)| (index, page.source(), classify(&page, request)))
                .collect()
        };
        let mut results = cold.into_iter().peekable();
        let mut combined = Vec::<products::Group>::new();
        let mut built_rows = 0;
        for (index, page) in pages.iter().enumerate() {
            let key = (page.key(), array);
            let groups = if results.peek().is_some_and(|row| row.0 == index) {
                let (_, source, result) = results.next().unwrap();
                // Consume errors at the first original logical page/slot.
                let groups = result?;
                let rows = count(&groups);
                self.built += 1;
                self.rows_built += rows as u64;
                built_rows += rows;
                self.entries.insert(
                    key,
                    Entry {
                        source,
                        groups: groups.clone(),
                    },
                );
                self.order.push_back(key);
                groups
            } else {
                let groups = self.entries[&key].groups.clone();
                self.lent += 1;
                self.rows_lent += count(&groups) as u64;
                groups
            };
            for group in groups.iter() {
                let position = combined
                    .iter()
                    .position(|current| {
                        current.class.group(n::ImageKind::Sampled)
                            == group.class.group(n::ImageKind::Sampled)
                    })
                    .unwrap_or_else(|| {
                        combined.push(products::Group::with_capacity(
                            group.class,
                            pages.len().min(64),
                        ));
                        combined.len() - 1
                    });
                combined[position].push(group.rows.clone());
            }
        }
        // Optional source metadata only. Original pages and already-admitted
        // catalogues own their exact rows independently of this nomination.
        const MAX_PAGES: usize = 4096;
        // Scan only after another working set of new pages, or at capacity.
        // Exact weak source identity makes an unpruned dead entry ineligible.
        if self.entries.len() > MAX_PAGES || self.built >= self.next_cleanup {
            let before = self.entries.len();
            self.entries.retain(|_, entry| entry.source.alive());
            self.expired += (before - self.entries.len()) as u64;
            self.order.retain(|key| self.entries.contains_key(key));
            self.next_cleanup = self.built + self.entries.len().max(64) as u64;
        }
        while self.order.len() > MAX_PAGES {
            self.entries.remove(&self.order.pop_front().unwrap());
        }
        Ok((combined, built_rows))
    }
}

fn count(groups: &[Group]) -> usize {
    groups.iter().map(|group| group.rows.entries.len()).sum()
}
fn classify(page: &TexturePage, request: ViewRequest) -> Result<Arc<[Group]>, BootFault> {
    let array = request == ViewRequest::SampledArray2D;
    let mut groups = Vec::<(ImageClass, Vec<(u32, (CheckedView, u32))>)>::new();
    for (id, texture) in page.textures() {
        let Some((class, view)) = checked_image(&texture, request)? else {
            continue;
        };
        if array && !(class.shape == n::ImageShape::D2 && class.arrayed) {
            continue;
        }
        let index = groups
            .iter()
            .position(|(other, _)| {
                other.group(n::ImageKind::Sampled) == class.group(n::ImageKind::Sampled)
            })
            .unwrap_or_else(|| {
                groups.push((class, Vec::new()));
                groups.len() - 1
            });
        groups[index].1.push((id, (view, n::ACCESS_READ)));
    }
    Ok(groups
        .into_iter()
        .map(|(class, entries)| Group {
            class,
            rows: Arc::new(RowPage::new(entries)),
        })
        .collect())
}
impl fmt::Display for Pages {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use std::mem::size_of;
        let bytes = 2 * self.entries.capacity() * size_of::<((TexturePageKey, bool), Entry)>()
            + self.order.capacity() * size_of::<(TexturePageKey, bool)>()
            + self
                .entries
                .values()
                .map(|entry| {
                    std::mem::size_of_val(entry.groups.as_ref())
                        + 2 * size_of::<usize>()
                        + entry
                            .groups
                            .iter()
                            .map(|group| group.rows.retained_bytes())
                            .sum::<usize>()
                })
                .sum::<usize>();
        write!(
            f,
            "catalogue_page_builds={} catalogue_page_lends={} catalogue_page_rows_built={} catalogue_page_rows_lent={} catalogue_page_expired={} catalogue_page_entries={} catalogue_page_bound_bytes={bytes}",
            self.built,
            self.lent,
            self.rows_built,
            self.rows_lent,
            self.expired,
            self.entries.len()
        )
    }
}
