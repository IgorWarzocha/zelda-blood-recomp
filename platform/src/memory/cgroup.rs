//! Finite cgroup pressure boundaries and kernel-owned file-page reclamation.
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub(super) struct Group {
    path: PathBuf,
    high: Option<u64>,
    maximum: Option<u64>,
    pub limit: u64,
    pub charge: u64,
}

impl Group {
    pub fn headroom(&self) -> u64 {
        self.limit.saturating_sub(self.charge)
    }
}

#[derive(Debug)]
pub(super) struct FileUsage {
    anon: u64,
    file: u64,
    inactive_file: u64,
    shmem: u64,
    dirty: u64,
    writeback: u64,
}

impl FileUsage {
    fn read(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path.join("memory.stat")).ok()?;
        let field = |name| {
            text.lines().find_map(|line| {
                let (key, value) = line.split_once(' ')?;
                (key == name)
                    .then(|| value.trim().parse::<u64>().ok())
                    .flatten()
            })
        };
        Some(Self {
            anon: field("anon")?,
            file: field("file")?,
            inactive_file: field("inactive_file")?,
            shmem: field("shmem")?,
            dirty: field("file_dirty")?,
            writeback: field("file_writeback")?,
        })
    }

    fn clean_inactive(&self) -> u64 {
        // shmem is included in the type-based file counter, but lives on the
        // anonymous LRU. Do not subtract it a second time from inactive_file.
        self.inactive_file
            .min(self.file.saturating_sub(self.shmem))
            .saturating_sub(self.dirty)
            .saturating_sub(self.writeback)
    }
}

fn number(path: &Path, name: &str) -> Option<u64> {
    std::fs::read_to_string(path.join(name))
        .ok()?
        .trim()
        .parse()
        .ok()
}

pub(super) fn limiting_group() -> Option<Group> {
    let groups = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let relative = groups.lines().find_map(|line| line.strip_prefix("0::"))?;
    let root = Path::new("/sys/fs/cgroup");
    let path = root.join(relative.trim_start_matches('/'));
    path.ancestors()
        .take_while(|group| group.starts_with(root))
        .filter_map(|path| {
            let high = number(path, "memory.high");
            let maximum = number(path, "memory.max");
            Some(Group {
                path: path.to_owned(),
                high,
                maximum,
                limit: high.into_iter().chain(maximum).min()?,
                charge: number(path, "memory.current")?,
            })
        })
        .min_by_key(Group::headroom)
}

pub(super) fn diagnostic() -> Option<(Group, Option<FileUsage>)> {
    let group = limiting_group()?;
    let usage = FileUsage::read(&group.path);
    Some((group, usage))
}

/// Do not predict free memory from a file-cache counter. Ask the kernel for
/// actual reclaim, then let admission remeasure every boundary before granting.
pub(super) fn reclaim_file_headroom(required: u64) -> bool {
    let Some((group, Some(usage))) = diagnostic() else {
        return false;
    };
    let needed = required.saturating_sub(group.headroom());
    let bytes = needed.min(usage.clean_inactive());
    if bytes == 0 {
        return false;
    }
    // swappiness=0 excludes anonymous swap reclaim, including RAM-backed zram.
    // Unsupported kernels/delegations remain visible; never retry without it.
    let result = std::fs::write(
        group.path.join("memory.reclaim"),
        format!("{bytes} swappiness=0"),
    );
    let after = number(&group.path, "memory.current");
    eprintln!(
        "compiler.memory file_reclaim group={} high={:?} max={:?} current={} required={required} requested={bytes} anon={} file={} inactive_file={} shmem={} dirty={} writeback={} current_after={after:?} status={result:?}",
        group.path.display(),
        group.high,
        group.maximum,
        group.charge,
        usage.anon,
        usage.file,
        usage.inactive_file,
        usage.shmem,
        usage.dirty,
        usage.writeback,
    );
    // EAGAIN can mean partial reclaim. Only the next pressure sample, never
    // the requested bytes or syscall status, can authorize a compilation.
    true
}
