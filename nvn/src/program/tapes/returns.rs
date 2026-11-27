//! Publish completed, exclusive loans before lookup. A rejected or displaced
//! executable leaves the directory here, but its destructor belongs to the
//! physical retirement cohort, never the next caller of the tape index.
use super::{Cache, Lease, Template};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct Returns(Vec<(Arc<Cache>, Vec<Template>)>);

pub(crate) struct Discarded {
    _owners: Vec<Template>,
    pub(crate) owners: usize,
    pub(crate) tape_bytes: u64,
}

impl Returns {
    pub(in crate::program) fn collect(&mut self, loan: &mut Lease) {
        let Some(mut template) = loan.template.take() else {
            return;
        };
        template.physically_retired = true;
        template.preprocessed = true;
        template.protected |= loan.reused;
        match self.0.last_mut() {
            Some((cache, templates)) if Arc::ptr_eq(cache, &loan.cache) => {
                templates.push(template);
            }
            _ => self.0.push((loan.cache.clone(), vec![template])),
        }
    }

    pub(crate) fn publish(self) -> Discarded {
        let mut discarded = Vec::new();
        for (cache, templates) in self.0 {
            match cache.idle.lock() {
                Ok(mut idle) => {
                    for template in templates {
                        discarded.extend(idle.give(template));
                    }
                }
                // A poisoned cache cannot lend a new executable. Preserve
                // the ordinary decline and retire these original owners.
                Err(_) => discarded.extend(templates),
            };
        }
        let tape_bytes = discarded.iter().map(Template::total_bytes).sum();
        Discarded {
            owners: discarded.len(),
            tape_bytes,
            _owners: discarded,
        }
    }
}
