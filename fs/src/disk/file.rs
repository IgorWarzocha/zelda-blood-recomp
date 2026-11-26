//! Positional copy, compare, and hash of one file.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::path::Path;

use std::os::unix::fs::FileExt;

use sha2::{Digest, Sha256};

use super::meta::{DiskId, identity};

const CHUNK: usize = 64 * 1024;

pub(crate) fn copy_file(src: &Path, dst: &Path, durable: bool) -> io::Result<u64> {
    let input = File::open(src)?;
    let output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)?;
    let len = input.metadata()?.len();
    let mut buffer = vec![0u8; CHUNK.min(len as usize).max(1)];
    let mut at = 0u64;
    while at < len {
        let want = ((len - at) as usize).min(buffer.len());
        let got = input.read_at(&mut buffer[..want], at)?;
        if got == 0 {
            return Err(io::Error::new(ErrorKind::UnexpectedEof, "copy"));
        }
        output.write_all_at(&buffer[..got], at)?;
        at += got as u64;
    }
    if durable {
        output.sync_all()?;
    }
    Ok(len)
}

/// False when either file cannot be read. Callers treat that as "not the same".
pub(crate) fn same_bytes(left: &Path, right: &Path) -> bool {
    let Ok(a) = File::open(left) else {
        return false;
    };
    let Ok(b) = File::open(right) else {
        return false;
    };
    let (Ok(ma), Ok(mb)) = (a.metadata(), b.metadata()) else {
        return false;
    };
    if ma.len() != mb.len() {
        return false;
    }
    if ma.len() == 0 {
        return true;
    }
    let mut left_buf = vec![0u8; CHUNK.min(ma.len() as usize)];
    let mut right_buf = vec![0u8; left_buf.len()];
    let mut at = 0u64;
    while at < ma.len() {
        let want = ((ma.len() - at) as usize).min(left_buf.len());
        let (Ok(na), Ok(nb)) = (
            a.read_at(&mut left_buf[..want], at),
            b.read_at(&mut right_buf[..want], at),
        ) else {
            return false;
        };
        if na == 0 || na != nb || left_buf[..na] != right_buf[..nb] {
            return false;
        }
        at += na as u64;
    }
    true
}

pub(crate) fn same_inode(left: &Path, right: &Path) -> bool {
    let (Ok(a), Ok(b)) = (File::open(left), File::open(right)) else {
        return false;
    };
    match (identity(&a), identity(&b)) {
        (Ok(left_id), Ok(right_id)) => same_disk_id(left_id, right_id),
        _ => false,
    }
}

pub(crate) fn hash_file(file: &File, offset: u64, size: u64) -> io::Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; CHUNK.min(size as usize).max(1)];
    let mut done = 0u64;
    while done < size {
        let at = offset
            .checked_add(done)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "hash offset"))?;
        let want = ((size - done) as usize).min(buffer.len());
        let got = match file.read_at(&mut buffer[..want], at) {
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            result => result?,
        };
        if got == 0 {
            return Err(io::Error::new(ErrorKind::UnexpectedEof, "hash"));
        }
        hasher.update(&buffer[..got]);
        done += got as u64;
    }
    Ok(hasher.finalize().into())
}

fn same_disk_id(left: DiskId, right: DiskId) -> bool {
    left.volume == right.volume && left.file_id == right.file_id
}
