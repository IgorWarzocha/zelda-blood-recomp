//! Latest-version LRU caches and actual-completion retirement.
use super::*;

impl Executor {
    pub(super) fn collect_bindless(&mut self) -> Result<(), Error> {
        // Bounded latest-version caches; physical users retain their own Arcs.
        // Failed dependency preparation may have observed an uncached key.
        let tables = &self.bindless.tables;
        self.bindless
            .table_uses
            .retain(|key, _| tables.contains_key(key));
        let sources = &self.bindless.sources;
        self.bindless
            .source_uses
            .retain(|key, _| sources.contains_key(key));
        while self.bindless.tables.len() > 128 {
            let Some((&key, _)) = self
                .bindless
                .table_uses
                .iter()
                .filter(|(key, _)| {
                    self.bindless.tables.get(*key).is_some_and(|table| {
                        !self
                            .bindless
                            .prepared
                            .values()
                            .any(|prepared| Arc::ptr_eq(prepared, table))
                    })
                })
                .min_by_key(|(_, used)| *used)
            else {
                break;
            };
            self.bindless.table_uses.remove(&key);
            self.bindless
                .retired_tables
                .push(self.bindless.tables.remove(&key).unwrap());
        }
        while self.bindless.sources.len() > 64 {
            let key = *self
                .bindless
                .source_uses
                .iter()
                .min_by_key(|(_, used)| *used)
                .map(|(key, _)| key)
                .ok_or(Error::Argument)?;
            self.bindless.source_uses.remove(&key);
            self.bindless
                .retired_sources
                .push(self.bindless.sources.remove(&key).unwrap());
        }
        let mut i = 0;
        while i < self.bindless.retired_tables.len() {
            if Arc::strong_count(&self.bindless.retired_tables[i]) == 1 {
                let old = self.bindless.retired_tables.swap_remove(i);
                if Arc::strong_count(&old.map) == 1 {
                    self.gpu
                        .destroy_buffer(old.map.id)
                        .map_err(Error::Renderer)?;
                }
            } else {
                i += 1;
            }
        }
        let mut i = 0;
        while i < self.bindless.retired_sources.len() {
            if Arc::strong_count(&self.bindless.retired_sources[i]) == 1 {
                let old = self.bindless.retired_sources.swap_remove(i);
                self.gpu
                    .destroy_buffer(old.buffer)
                    .map_err(Error::Renderer)?;
            } else {
                i += 1;
            }
        }
        Ok(())
    }
}
