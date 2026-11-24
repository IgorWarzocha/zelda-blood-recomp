//! Same-boot exact byte verification for the pinned hot RX ELF.
use std::{
    fs::{File, Metadata, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: i64,
    modified_ns: i64,
    changed: i64,
    changed_ns: i64,
}

impl Stamp {
    pub fn from_metadata(m: &Metadata) -> Self {
        Self {
            device: m.dev(),
            inode: m.ino(),
            size: m.len(),
            modified: m.mtime(),
            modified_ns: m.mtime_nsec(),
            changed: m.ctime(),
            changed_ns: m.ctime_nsec(),
        }
    }

    fn encode(self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}",
            self.device,
            self.inode,
            self.size,
            self.modified,
            self.modified_ns,
            self.changed,
            self.changed_ns
        )
    }
}

fn private_owner(meta: &Metadata) -> bool {
    meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0
}

fn hot_rx_proof(profile: &Path, sha: &str, stamp: Stamp) -> Option<(PathBuf, String)> {
    let meta = std::fs::metadata(profile).ok()?;
    if !meta.is_dir() || !private_owner(&meta) {
        return None;
    }
    // Linux inode numbers may be reused across boots or mounts.
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let proof = format!("ZELDARX01\t{}\t{sha}\t{}\n", boot.trim(), stamp.encode());
    Some((profile.join("compiled-hot-rx.receipt"), proof))
}

fn proof_matches(path: &Path, proof: &str) -> bool {
    let read = || -> io::Result<bool> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || !private_owner(&meta) || meta.len() != proof.len() as u64 {
            return Ok(false);
        }
        let mut text = String::new();
        file.take(proof.len() as u64 + 1)
            .read_to_string(&mut text)?;
        Ok(text == proof)
    };
    read().unwrap_or(false)
}

fn retain_hot_rx_proof(path: &Path, proof: &str) -> io::Result<()> {
    let pending = path.with_extension(format!("pending-{}", std::process::id()));
    let mut file: File = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&pending)?;
    let saved = file
        .write_all(proof.as_bytes())
        .and_then(|()| std::fs::rename(&pending, path));
    if saved.is_err() {
        let _ = std::fs::remove_file(pending);
    }
    saved
}

pub(super) fn verify(
    profile: &Path,
    file: &File,
    pinned: &Path,
    sha: &str,
    stamp: Stamp,
    hash: impl FnOnce(&Path) -> io::Result<String>,
) -> io::Result<bool> {
    let proof = hot_rx_proof(profile, sha, stamp);
    let reused = proof
        .as_ref()
        .is_some_and(|(path, proof)| proof_matches(path, proof));
    if !reused && hash(pinned)? != sha {
        return Ok(false);
    }
    if Stamp::from_metadata(&file.metadata()?) != stamp {
        return Err(io::Error::other(
            "pinned guest ELF changed during verification",
        ));
    }
    if !reused
        && let Some((path, proof)) = proof
        && let Err(error) = retain_hot_rx_proof(&path, &proof)
    {
        eprintln!("host: cannot retain hot RX ELF proof: {error}; bytes were verified");
    }
    eprintln!(
        "guest-hot-text: ELF verification reused={reused} hashed_bytes={}",
        if reused { 0 } else { stamp.size }
    );
    Ok(true)
}
