//! Fixed-size claims from the single desktop broker, with immutable ownership.
use super::*;
use progress::Node;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Chunk {
    pub id: usize,
    pub start: usize,
    pub end: usize,
    pub owner: Node,
}

pub(super) fn ledger(directory: &Path, total: usize) -> Result<Vec<Chunk>, Error> {
    let limit = total
        .div_ceil(sources::CHUNK_SIZE)
        .checked_mul(96)
        .ok_or(Error::Argument)?;
    let Some(text) = read_optional(&directory.join("claims.tsv"), limit)? else {
        return Ok(Vec::new());
    };
    if !text.is_empty() && !text.ends_with('\n') {
        return Err(failure("incomplete claim ledger"));
    }
    let mut chunks = Vec::new();
    for line in text.lines() {
        let columns: Vec<_> = line.split('\t').collect();
        if columns.len() != 4 {
            return Err(failure("claim ledger requires four fields"));
        }
        let parse = |value: &str| {
            value
                .parse::<usize>()
                .map_err(|_| failure("invalid claim index/range"))
        };
        let chunk = Chunk {
            id: parse(columns[0])?,
            start: parse(columns[1])?,
            end: parse(columns[2])?,
            owner: match columns[3] {
                "desktop" => Node::Local,
                "server" => Node::Server,
                _ => return Err(failure("invalid claim owner")),
            },
        };
        let start = chunks
            .len()
            .checked_mul(sources::CHUNK_SIZE)
            .ok_or(Error::Argument)?;
        let end = start
            .checked_add(sources::CHUNK_SIZE)
            .ok_or(Error::Argument)?
            .min(total);
        if chunk.id != chunks.len() || chunk.start != start || chunk.end != end || start >= end {
            return Err(failure(
                "claim ledger is not the monotonic fixed-size work list",
            ));
        }
        chunks.push(chunk);
    }
    Ok(chunks)
}

pub(super) struct Client<'a> {
    directory: PathBuf,
    work: String,
    total: usize,
    sequence: usize,
    previous: Option<Chunk>,
    cancel: &'a AtomicBool,
}

impl<'a> Client<'a> {
    pub fn new(directory: PathBuf, work: String, total: usize, cancel: &'a AtomicBool) -> Self {
        Self {
            directory,
            work,
            total,
            sequence: 0,
            previous: None,
            cancel,
        }
    }

    pub fn next(&mut self) -> Result<Option<Chunk>, Error> {
        let completed = self
            .previous
            .map_or_else(|| "-".into(), |chunk| chunk.id.to_string());
        atomic_at(&self.directory, "localclaim-request.tsv", format!(
            "version\t1\ncompiler\t{}\nwork\t{}\ntotal\t{}\nchunk_size\t{}\nsequence\t{}\ncompleted_chunk\t{completed}\n",
            n::compiler_identity(), self.work, self.total, sources::CHUNK_SIZE, self.sequence,
        ).as_bytes())?;
        loop {
            if self.cancel.load(Ordering::Acquire) {
                return Err(failure("local chunk claiming cancelled"));
            }
            check_failure_at(&self.directory)?;
            if let Some(response) = header_at(&self.directory, "localclaim-response.tsv")? {
                if response.len() != 9
                    || field(&response, "version")? != "1"
                    || field(&response, "compiler")? != n::compiler_identity()
                    || field(&response, "work")? != self.work
                    || number(&response, "total")? != self.total
                    || number(&response, "chunk_size")? != sources::CHUNK_SIZE
                {
                    return Err(failure("local claim response identity/schema mismatch"));
                }
                let sequence = number(&response, "sequence")?;
                if sequence > self.sequence {
                    return Err(failure("local claim response skipped a request"));
                }
                if sequence == self.sequence {
                    let claim = self.accept(&response)?;
                    self.sequence = self.sequence.checked_add(1).ok_or(Error::Argument)?;
                    self.previous = claim;
                    return Ok(claim);
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn accept(&self, response: &Header) -> Result<Option<Chunk>, Error> {
        let chunks = ledger(&self.directory, self.total)?;
        let id = field(response, "chunk")?;
        let start = number(response, "start")?;
        let end = number(response, "end")?;
        if id == "-" {
            if start != 0 || end != 0 || chunks.len() != self.total.div_ceil(sources::CHUNK_SIZE) {
                return Err(failure(
                    "local claims ended before all chunks were assigned",
                ));
            }
            return Ok(None);
        }
        let id = id
            .parse::<usize>()
            .map_err(|_| failure("invalid assigned chunk"))?;
        let Some(&chunk) = chunks.get(id) else {
            return Err(failure("claim response precedes ownership publication"));
        };
        if chunk.owner != Node::Local
            || chunk.start != start
            || chunk.end != end
            || self.previous.is_some_and(|previous| id <= previous.id)
        {
            return Err(failure(
                "local claim response changed or repeated ownership",
            ));
        }
        Ok(Some(chunk))
    }
}
