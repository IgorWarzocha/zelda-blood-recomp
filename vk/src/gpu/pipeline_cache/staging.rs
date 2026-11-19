//! Keep an unfinished, possibly multi-GiB snapshot unnamed until publication.
use std::{
    ffi::CString,
    fs::{self, File, OpenOptions},
    io,
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawFd},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub(super) struct Staging {
    pub file: File,
    link: PathBuf,
    linked: bool,
}

impl Staging {
    pub fn new(path: &Path, length: usize) -> io::Result<Self> {
        let directory = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(directory)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_TMPFILE)
            .open(directory)?;
        // Sparse set_len can SIGBUS in vkGetPipelineCacheData on a full disk.
        // Fail the optional snapshot before the driver touches its mapping.
        if unsafe { libc::fallocate(file.as_raw_fd(), 0, 0, length as i64) } != 0 {
            return Err(io::Error::last_os_error());
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let link = path.with_extension(format!("{}-{serial}.tmp", std::process::id()));
        Ok(Self {
            file,
            link,
            linked: false,
        })
    }

    pub fn publish(&mut self, path: &Path) -> io::Result<()> {
        let target = CString::new(self.link.as_os_str().as_bytes())?;
        // Follow our proc fd link: unlike AT_EMPTY_PATH this needs no capability.
        let fd = CString::new(format!("/proc/self/fd/{}", self.file.as_raw_fd())).unwrap();
        if unsafe {
            libc::linkat(
                libc::AT_FDCWD,
                fd.as_ptr(),
                libc::AT_FDCWD,
                target.as_ptr(),
                libc::AT_SYMLINK_FOLLOW,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        self.linked = true;
        fs::rename(&self.link, path)?;
        self.linked = false;
        Ok(())
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if self.linked {
            let _ = fs::remove_file(&self.link);
        }
    }
}
