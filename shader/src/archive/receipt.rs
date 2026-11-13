//! Reuse exact archive-owned program groups, never runtime shader readiness.
use super::*;
use std::{fs, io::Read, time::Duration};

const MAGIC: &[u8; 8] = b"TKAIR001";
const MAX_BYTES: u64 = 128 * 1024 * 1024;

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
        let Some(cache) = &mut self.archive_cache else {
            return self.scan(name, bytes, 0, pulse);
        };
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
        match load(&self.root, name, &key, &self.seen) {
            Ok(Some(receipt)) => {
                self.restore_archive(receipt, pulse)?;
                let cache = self.archive_cache.as_mut().unwrap();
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
        let cache = self.archive_cache.as_mut().unwrap();
        cache.reuse_time += start.elapsed();
        cache.misses += 1;
        let first = self.inventory.programs.len();
        let visited = self.progress.programs;
        let start = Instant::now();
        self.scan(name, bytes, 0, pulse)?;
        remember(
            &self.root,
            name,
            &key,
            self.progress.programs - visited,
            &self.inventory.programs[first..],
        )?;
        self.archive_cache.as_mut().unwrap().rebuild_time += start.elapsed();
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

fn path(root: &Path, name: &str) -> PathBuf {
    // One atomic slot per logical archive; changed contents replace the receipt.
    root.join("archive-inventory").join(format!(
        "{}.inventory",
        crate::identity::hex_encode(&crate::sha256::sha256(name.as_bytes()))
    ))
}

fn load(
    root: &Path,
    name: &str,
    key: &[u8; 32],
    seen: &HashSet<[u8; 32]>,
) -> Result<Option<Receipt>, Error> {
    let file = match fs::File::open(path(root, name)) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error(format!("open archive receipt: {error}"))),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| Error(format!("read archive receipt: {error}")))?;
    if bytes.len() < 124 || bytes.len() as u64 > MAX_BYTES || &bytes[..8] != MAGIC {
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
    let mut checked = HashSet::new();
    for stage in inventory
        .programs
        .iter()
        .flat_map(|program| &program.stages)
    {
        if seen.contains(&stage.source) || !checked.insert(stage.source) {
            continue;
        }
        let original = ampere::provenance::original_path(root, &stage.source);
        let metadata = fs::metadata(&original)
            .map_err(|error| Error(format!("archive original {}: {error}", original.display())))?;
        // This checks availability only. The consuming compiler still checks
        // complete original bytes, checksum and normalized producer identity.
        if !metadata.is_file() || !(104..=64 * 1024 * 1024).contains(&metadata.len()) {
            return Err(Error(format!(
                "archive original extent {}",
                original.display()
            )));
        }
    }
    Ok(Some(Receipt {
        visited_programs,
        inventory,
    }))
}

fn remember(
    root: &Path,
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
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Error(
            "archive inventory receipt exceeds ingestion limit".into(),
        ));
    }
    ampere::provenance::atomic(&path(root, name), &bytes).map_err(Error)
}
