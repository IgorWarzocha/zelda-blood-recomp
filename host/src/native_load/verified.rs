//! Reuse verified ExeFS bytes only while their complete file identity is unchanged.
use std::{
    collections::BTreeMap,
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const MAGIC: &str = "TKEXEF01";

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: i64,
    modified_ns: i64,
    changed: i64,
    changed_ns: i64,
}

impl Stamp {
    fn read(path: &Path) -> io::Result<Self> {
        let m = std::fs::metadata(path)?;
        if !m.is_file() {
            return Err(io::Error::other("ExeFS input is not a regular file"));
        }
        Ok(Self {
            device: m.dev(),
            inode: m.ino(),
            size: m.len(),
            modified: m.mtime(),
            modified_ns: m.mtime_nsec(),
            changed: m.ctime(),
            changed_ns: m.ctime_nsec(),
        })
    }
}

#[derive(Clone)]
struct Proof {
    digest: String,
    stamp: Stamp,
}

pub(super) struct Verification {
    path: PathBuf,
    previous: BTreeMap<String, Proof>,
    verified: BTreeMap<String, Proof>,
    reused: usize,
    hashed: usize,
    hashed_bytes: u64,
}

impl Verification {
    pub(super) fn open(profile: &Path) -> Self {
        let path = profile.join("compiled-exefs.receipt");
        let previous = match std::fs::read_to_string(&path) {
            Ok(text) => decode(&text).unwrap_or_else(|| {
                eprintln!(
                    "host: invalid ExeFS verification receipt {}; rechecking bytes",
                    path.display()
                );
                BTreeMap::new()
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => {
                eprintln!("host: cannot read ExeFS verification receipt: {e}; rechecking bytes");
                BTreeMap::new()
            }
        };
        Self {
            path,
            previous,
            verified: BTreeMap::new(),
            reused: 0,
            hashed: 0,
            hashed_bytes: 0,
        }
    }

    pub(super) fn verify(&mut self, exefs: &Path, name: &str, expected: &str) -> io::Result<bool> {
        let path = exefs.join(name);
        let stamp = Stamp::read(&path)?;
        if self
            .previous
            .get(name)
            .is_some_and(|p| p.digest == expected && p.stamp == stamp)
        {
            self.reused += 1;
        } else {
            let actual = fs::hash_file(&path)?;
            if Stamp::read(&path)? != stamp {
                return Err(io::Error::other(format!(
                    "{name} changed during ExeFS verification"
                )));
            }
            self.hashed += 1;
            self.hashed_bytes += stamp.size;
            if actual != expected {
                return Ok(false);
            }
        }
        self.verified.insert(
            name.to_owned(),
            Proof {
                digest: expected.to_owned(),
                stamp,
            },
        );
        Ok(true)
    }

    pub(super) fn finish(self, exefs: &Path) -> io::Result<()> {
        for (name, proof) in &self.verified {
            if Stamp::read(&exefs.join(name))? != proof.stamp {
                return Err(io::Error::other(format!(
                    "{name} changed during ExeFS verification"
                )));
            }
        }
        eprintln!(
            "host: ExeFS verification files={} reused={} hashed={} hashed_bytes={}",
            self.verified.len(),
            self.reused,
            self.hashed,
            self.hashed_bytes
        );
        let mut text = format!("{MAGIC}\n");
        for (name, p) in &self.verified {
            let s = p.stamp;
            text.push_str(&format!(
                "{name}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                p.digest,
                s.device,
                s.inode,
                s.size,
                s.modified,
                s.modified_ns,
                s.changed,
                s.changed_ns
            ));
        }
        let pending = self
            .path
            .with_extension(format!("pending-{}", std::process::id()));
        let saved = (|| {
            std::fs::create_dir_all(self.path.parent().unwrap())?;
            std::fs::write(&pending, text)?;
            std::fs::rename(&pending, &self.path)
        })();
        if let Err(e) = saved {
            let _ = std::fs::remove_file(pending);
            eprintln!("host: cannot retain ExeFS verification receipt: {e}; bytes were verified");
        }
        Ok(())
    }
}

fn decode(text: &str) -> Option<BTreeMap<String, Proof>> {
    let mut lines = text.lines();
    if lines.next()? != MAGIC {
        return None;
    }
    let mut proofs = BTreeMap::new();
    for line in lines {
        let mut f = line.split('\t');
        let name = f.next()?;
        if !matches!(name, "main" | "subsdk0" | "sdk" | "rtld" | "main.npdm") {
            return None;
        }
        let digest = f.next()?;
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let stamp = Stamp {
            device: f.next()?.parse().ok()?,
            inode: f.next()?.parse().ok()?,
            size: f.next()?.parse().ok()?,
            modified: f.next()?.parse().ok()?,
            modified_ns: f.next()?.parse().ok()?,
            changed: f.next()?.parse().ok()?,
            changed_ns: f.next()?.parse().ok()?,
        };
        if f.next().is_some()
            || proofs
                .insert(
                    name.to_owned(),
                    Proof {
                        digest: digest.to_owned(),
                        stamp,
                    },
                )
                .is_some()
        {
            return None;
        }
    }
    Some(proofs)
}
