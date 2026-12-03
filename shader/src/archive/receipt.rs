//! Reuse exact archive-owned program groups, never runtime shader readiness.
use super::*;
use std::{rc::Rc, time::Duration};

const MAGIC: &[u8; 8] = b"TKAIR001";

#[derive(Default)]
pub(super) struct Cache {
    dictionary: [u8; 32],
    hits: usize,
    misses: usize,
    hash_time: Duration,
    reuse_time: Duration,
    rebuild_time: Duration,
}

impl Cache {
    pub(super) fn dictionary(&mut self, bytes: &[u8]) {
        let mut input = self.dictionary.to_vec();
        input.extend_from_slice(&crate::sha256::sha256(bytes));
        self.dictionary = crate::sha256::sha256(&input);
    }

    pub(super) fn report(&self) {
        eprintln!(
            "shader: archive inventory cache hits={} rebuilt={} hash_ms={} reuse_ms={} rebuild_ms={}; compressed inputs hashed, exact program ownership retained, original/artifact validation remains at consumption",
            self.hits,
            self.misses,
            self.hash_time.as_millis(),
            self.reuse_time.as_millis(),
            self.rebuild_time.as_millis()
        );
    }
}

struct Receipt {
    visited_programs: usize,
    inventory: SourceInventory,
}

impl Discovery {
    pub(super) fn ingest_archive(
        &mut self,
        name: &str,
        bytes: &[u8],
        pulse: &mut dyn FnMut() -> Result<(), Error>,
    ) -> Result<(), Error> {
        if self.store.is_none() {
            self.store = store::reader(&self.root).map_err(Error)?.map(Rc::new);
        }
        let cache = &mut self.archive_cache;
        let start = Instant::now();
        let mut identity = MAGIC.to_vec();
        identity.extend_from_slice(env!("ZELDA_ARCHIVE_DISCOVERY_ID").as_bytes());
        identity.extend_from_slice(&cache.dictionary);
        identity.extend_from_slice(&(name.len() as u64).to_le_bytes());
        identity.extend_from_slice(name.as_bytes());
        identity.extend_from_slice(&crate::sha256::sha256(bytes));
        let key = crate::sha256::sha256(&identity);
        cache.hash_time += start.elapsed();
        let start = Instant::now();
        match self
            .store
            .as_deref()
            .map_or(Ok(None), |db| load(db, name, &key))
        {
            Ok(Some(receipt)) => {
                self.restore_archive(receipt, pulse)?;
                let cache = &mut self.archive_cache;
                cache.hits += 1;
                cache.reuse_time += start.elapsed();
                return Ok(());
            }
            Ok(None) => (),
            Err(error) => eprintln!(
                "shader: archive inventory receipt rejected, rescanning {name}: {}",
                error.0
            ),
        }
        let cache = &mut self.archive_cache;
        cache.reuse_time += start.elapsed();
        cache.misses += 1;
        let first = self.inventory.programs.len();
        let visited = self.progress.programs;
        let start = Instant::now();
        let writable = self
            .store
            .as_deref()
            .map(|db| db.is_readonly(rusqlite::MAIN_DB))
            .transpose()
            .map_err(|error| Error(format!("archive source backing access: {error}")))?
            == Some(false);
        if !writable {
            drop(self.store.take());
            self.store = Some(Rc::new(store::writer(&self.root).map_err(Error)?));
        }
        let db = Rc::clone(self.store.as_ref().expect("archive source writer"));
        let tx = db
            .unchecked_transaction()
            .map_err(|error| Error(format!("begin archive source commit: {error}")))?;
        self.scan(name, bytes, 0, pulse)?;
        remember(
            &tx,
            name,
            &key,
            self.progress.programs - visited,
            &self.inventory.programs[first..],
        )?;
        tx.commit()
            .map_err(|error| Error(format!("commit archive source: {error}")))?;
        self.archive_cache.rebuild_time += start.elapsed();
        Ok(())
    }

    fn restore_archive(
        &mut self,
        receipt: Receipt,
        pulse: &mut dyn FnMut() -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.progress.programs = self
            .progress
            .programs
            .checked_add(receipt.visited_programs)
            .ok_or_else(|| Error("archive receipt program count overflow".into()))?;
        for (index, program) in receipt.inventory.programs.iter().enumerate() {
            for stage in &program.stages {
                if self.seen.insert(stage.source) {
                    self.progress.unique_stages += 1;
                    if stage.stage == crate::Stage::Compute {
                        self.progress.compute_stages += 1;
                    } else {
                        self.progress.graphics_stages += 1;
                    }
                }
            }
            if index % 128 == 127 {
                pulse()?;
            }
        }
        self.inventory.programs.extend(receipt.inventory.programs);
        Ok(())
    }
}

fn load(db: &rusqlite::Connection, name: &str, key: &[u8; 32]) -> Result<Option<Receipt>, Error> {
    let Some(bytes) = store::receipt(db, name, key).map_err(Error)? else {
        return Ok(None);
    };
    if bytes.len() < 124 || &bytes[..8] != MAGIC {
        return Err(Error("archive receipt header/extent".into()));
    }
    let end = bytes.len() - 32;
    if crate::sha256::sha256(&bytes[..end]) != bytes[end..] {
        return Err(Error("archive receipt checksum".into()));
    }
    if bytes[8..40] != *key {
        return Ok(None);
    }
    let visited_programs = usize::try_from(u64::from_le_bytes(bytes[40..48].try_into().unwrap()))
        .map_err(|_| Error("archive receipt program count".into()))?;
    let inventory = SourceInventory::decode(&bytes[48..end])?;
    if visited_programs < inventory.programs.len() {
        return Err(Error("archive receipt program ownership count".into()));
    }
    // The receipt and every newly introduced original committed together;
    // this database does not prune originals. Consumption still validates bytes.
    Ok(Some(Receipt {
        visited_programs,
        inventory,
    }))
}

fn remember(
    db: &rusqlite::Connection,
    name: &str,
    key: &[u8; 32],
    visited_programs: usize,
    programs: &[SourceProgram],
) -> Result<(), Error> {
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(key);
    bytes.extend_from_slice(&(visited_programs as u64).to_le_bytes());
    bytes.extend_from_slice(&SourceInventory::encode(programs));
    bytes.extend_from_slice(&crate::sha256::sha256(&bytes));
    if bytes.len() > store::MAX_RECEIPT as usize {
        return Err(Error(
            "archive inventory receipt exceeds ingestion limit".into(),
        ));
    }
    store::publish(db, name, key, &bytes).map_err(Error)
}
