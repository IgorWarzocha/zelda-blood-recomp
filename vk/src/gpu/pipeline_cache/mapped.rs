//! Linux file-backed cache snapshots: no second multi-GiB anonymous blob.
//! Loads map the opened inode read-only and pass that view to
//! `vkCreatePipelineCache`. Driver serialization is host-only; checksum and
//! durable commit happen after the live cache's exclusive lease is released.
use super::{ENVELOPE_BYTES, MAGIC, MAX_BLOB, fingerprint};
use ash::vk;
use std::{
    ffi::{CString, c_void},
    fs::{self, File, OpenOptions},
    io,
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawFd},
    path::{Path, PathBuf},
    ptr::NonNull,
    sync::atomic::{AtomicU64, Ordering},
};

unsafe extern "C" {
    fn mmap(
        address: *mut c_void,
        length: usize,
        protection: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(address: *mut c_void, length: usize) -> i32;
    fn msync(address: *mut c_void, length: usize, flags: i32) -> i32;
}

/// Read-only view of one complete cache file. Unmap after the driver create
/// returns; the pages are the file, not a cache-sized heap copy.
///
/// Cooperating writers publish a replacement inode with atomic rename, which
/// leaves this opened inode unchanged. An in-place truncate or rewrite of this
/// inode can SIGBUS or change bytes after the checksum. This load does not
/// lock the inode against that.
pub(super) struct Source {
    mapping: NonNull<u8>,
    mapped_length: usize,
    payload_length: usize,
}

impl Source {
    pub(super) fn open(path: &Path, properties: &vk::PhysicalDeviceProperties) -> io::Result<Self> {
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "incompatible or corrupt Vulkan cache file",
            )
        };
        let file_length = metadata.len();
        if !metadata.is_file()
            || file_length < ENVELOPE_BYTES + 32
            || file_length > MAX_BLOB + ENVELOPE_BYTES
        {
            return Err(invalid());
        }
        let mapped_length = usize::try_from(file_length).map_err(|_| invalid())?;
        // Linux ABI: PROT_READ=1, MAP_PRIVATE=2. Private avoids writing the
        // file and avoids an anonymous cache-sized buffer. It does not freeze
        // this inode: cooperating saves must publish with rename.
        let pointer = unsafe {
            mmap(
                std::ptr::null_mut(),
                mapped_length,
                1,
                2,
                file.as_raw_fd(),
                0,
            )
        };
        if pointer == (-1isize) as *mut c_void {
            return Err(io::Error::last_os_error());
        }
        let Some(mapping) = NonNull::new(pointer.cast()) else {
            unsafe { munmap(pointer, mapped_length) };
            return Err(io::Error::other("null cache mapping"));
        };
        let mut source = Self {
            mapping,
            mapped_length,
            payload_length: 0,
        };
        // A length that already differs from the mapped span is a damaged
        // inode. This comparison is not a safeguard for a truncate that
        // happens after it, including during vkCreatePipelineCache.
        if file.metadata()?.len() != file_length {
            return Err(invalid());
        }
        source.accept(properties)?;
        Ok(source)
    }

    pub(super) fn payload(&self) -> &[u8] {
        unsafe {
            std::slice::from_raw_parts(
                self.mapping.as_ptr().add(ENVELOPE_BYTES as usize),
                self.payload_length,
            )
        }
    }

    fn accept(&mut self, properties: &vk::PhysicalDeviceProperties) -> io::Result<()> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "incompatible or corrupt Vulkan cache file",
            )
        };
        let mapped =
            unsafe { std::slice::from_raw_parts(self.mapping.as_ptr(), self.mapped_length) };
        let envelope = &mapped[..ENVELOPE_BYTES as usize];
        let length = u64::from_le_bytes(envelope[8..16].try_into().unwrap());
        let checksum = u64::from_le_bytes(envelope[16..24].try_into().unwrap());
        if &envelope[..8] != MAGIC || length < 32 || length > MAX_BLOB {
            return Err(invalid());
        }
        if length + ENVELOPE_BYTES != self.mapped_length as u64 {
            return Err(invalid());
        }
        let payload_length = usize::try_from(length).map_err(|_| invalid())?;
        let payload = &mapped[ENVELOPE_BYTES as usize..ENVELOPE_BYTES as usize + payload_length];
        if checksum != fingerprint(payload) || !device_header(payload, properties) {
            return Err(invalid());
        }
        self.payload_length = payload_length;
        Ok(())
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        if unsafe { munmap(self.mapping.as_ptr().cast(), self.mapped_length) } != 0 {
            eprintln!(
                "vk.pipeline_cache load unmap failed: {}",
                io::Error::last_os_error()
            );
        }
    }
}

pub(super) fn device_header(payload: &[u8], properties: &vk::PhysicalDeviceProperties) -> bool {
    if payload.len() < 32 {
        return false;
    }
    let word = |offset: usize| u32::from_le_bytes(payload[offset..offset + 4].try_into().unwrap());
    word(0) >= 32
        && word(0) as usize <= payload.len()
        && word(4) == vk::PipelineCacheHeaderVersion::ONE.as_raw() as u32
        && word(8) == properties.vendor_id
        && word(12) == properties.device_id
        && payload[16..32] == properties.pipeline_cache_uuid
}

pub(super) struct Snapshot {
    staging: Staging,
    path: PathBuf,
    mapping: Option<NonNull<u8>>,
    mapped_length: usize,
    payload_length: usize,
}

impl Snapshot {
    pub(super) fn capture(
        device: &ash::Device,
        cache: vk::PipelineCache,
        path: &Path,
    ) -> io::Result<Self> {
        let mut size = 0usize;
        let result = unsafe {
            (device.fp_v1_0().get_pipeline_cache_data)(
                device.handle(),
                cache,
                &mut size,
                std::ptr::null_mut(),
            )
        };
        if result != vk::Result::SUCCESS {
            return Err(io::Error::other(format!(
                "Vulkan cache size query: {result:?}"
            )));
        }
        if size < 32 || size as u64 > MAX_BLOB {
            return Err(io::Error::other(format!(
                "Vulkan cache snapshot size {size} outside safety budget"
            )));
        }
        let mapped_length = size
            .checked_add(ENVELOPE_BYTES as usize)
            .ok_or_else(|| io::Error::other("cache mapping length overflow"))?;
        let mut snapshot = Self {
            staging: Staging::new(path, mapped_length)?,
            path: path.to_owned(),
            mapping: None,
            mapped_length,
            payload_length: 0,
        };
        // Linux ABI: PROT_READ|PROT_WRITE=3, MAP_SHARED=1. The file owns all
        // mapped bytes; no anonymous Vec or duplicate write buffer is created.
        let pointer = unsafe {
            mmap(
                std::ptr::null_mut(),
                mapped_length,
                3,
                1,
                snapshot.staging.file.as_raw_fd(),
                0,
            )
        };
        if pointer == (-1isize) as *mut c_void {
            return Err(io::Error::last_os_error());
        }
        if pointer.is_null() {
            unsafe { munmap(pointer, mapped_length) };
            return Err(io::Error::other("null cache mapping"));
        }
        snapshot.mapping = NonNull::new(pointer.cast());
        let pointer = snapshot
            .mapping
            .ok_or_else(|| io::Error::other("null cache mapping"))?;
        let capacity = size;
        let result = unsafe {
            (device.fp_v1_0().get_pipeline_cache_data)(
                device.handle(),
                cache,
                &mut size,
                pointer.as_ptr().add(ENVELOPE_BYTES as usize).cast(),
            )
        };
        if result != vk::Result::SUCCESS || size < 32 || size > capacity {
            return Err(io::Error::other(format!(
                "Vulkan cache serialization: result={result:?} actual={size} capacity={capacity}"
            )));
        }
        snapshot.payload_length = size;
        Ok(snapshot)
    }

    pub(super) fn persist(mut self) -> io::Result<usize> {
        let pointer = self
            .mapping
            .ok_or_else(|| io::Error::other("cache mapping unavailable"))?;
        let payload = unsafe {
            std::slice::from_raw_parts(
                pointer.as_ptr().add(ENVELOPE_BYTES as usize),
                self.payload_length,
            )
        };
        let checksum = fingerprint(payload);
        let envelope =
            unsafe { std::slice::from_raw_parts_mut(pointer.as_ptr(), ENVELOPE_BYTES as usize) };
        envelope[..8].copy_from_slice(MAGIC);
        envelope[8..16].copy_from_slice(&(self.payload_length as u64).to_le_bytes());
        envelope[16..24].copy_from_slice(&checksum.to_le_bytes());
        // Linux MS_SYNC=4. Errors leave the previous complete cache untouched.
        if unsafe { msync(pointer.as_ptr().cast(), self.mapped_length, 4) } != 0 {
            return Err(io::Error::last_os_error());
        }
        self.unmap()?;
        self.staging
            .file
            .set_len(ENVELOPE_BYTES + self.payload_length as u64)?;
        self.staging.file.sync_all()?;
        self.staging.publish(&self.path)?;
        Ok(self.payload_length)
    }

    fn unmap(&mut self) -> io::Result<()> {
        if let Some(pointer) = self.mapping.take() {
            if unsafe { munmap(pointer.as_ptr().cast(), self.mapped_length) } != 0 {
                self.mapping = Some(pointer);
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}
impl Drop for Snapshot {
    fn drop(&mut self) {
        if let Err(error) = self.unmap() {
            eprintln!("vk.pipeline_cache cleanup unmap failed: {error}");
        }
    }
}

// Keep an unfinished, possibly multi-GiB snapshot unnamed until publication.
struct Staging {
    file: File,
    link: PathBuf,
    linked: bool,
}

impl Staging {
    fn new(path: &Path, length: usize) -> io::Result<Self> {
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

    fn publish(&mut self, path: &Path) -> io::Result<()> {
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
