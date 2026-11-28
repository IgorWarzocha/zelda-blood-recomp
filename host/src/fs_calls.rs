//! nn::fs AAPCS64 bindings. Guest pointers are always copied through AddressSpace.

use crate::{active, fault::BootFault};
use fs::Handle;
use host_cb::HostEntry;
use memory::GuestAddr;

macro_rules! entries {
    ($($name:literal => $function:path),* $(,)?) => {
        &[$(HostEntry { name: $name, function: $function }),*]
    };
}

pub(crate) static OVERRIDES: &[HostEntry] = entries![
    "_ZN2nn2fs8OpenFileEPNS0_10FileHandleEPKci" => file_open,
    "_ZN2nn2fs11GetFileSizeEPlNS0_10FileHandleE" => file_size,
    "_ZN2nn2fs9CloseFileENS0_10FileHandleE" => file_close,
    "_ZN2nn2fs12GetEntryTypeEPNS0_18DirectoryEntryTypeEPKc" => dir_entry_type,
    "_ZN2nn2fs8ReadFileEPmNS0_10FileHandleElPvm" => file_read,
    "_ZN2nn2fs8ReadFileEPmNS0_10FileHandleElPvmRKNS0_10ReadOptionE" => file_read,
    "_ZN2nn2fs8ReadFileENS0_10FileHandleElPvm" => file_read_exact,
    "_ZN2nn2fs9WriteFileENS0_10FileHandleElPKvmRKNS0_11WriteOptionE" => file_write,
    "_ZN2nn2fs11SetFileSizeENS0_10FileHandleEl" => file_set_size,
    "_ZN2nn2fs9FlushFileENS0_10FileHandleE" => file_flush,
    "_ZN2nn2fs10CreateFileEPKcl" => file_create,
    "_ZN2nn2fs10DeleteFileEPKc" => file_delete,
    "_ZN2nn2fs10RenameFileEPKcS2_" => file_rename,
    "_ZN2nn2fs15CreateDirectoryEPKc" => dir_create,
    "_ZN2nn2fs26DeleteDirectoryRecursivelyEPKc" => dir_delete_recursively,
    "_ZN2nn2fs13OpenDirectoryEPNS0_15DirectoryHandleEPKci" => dir_open,
    "_ZN2nn2fs13ReadDirectoryEPlPNS0_14DirectoryEntryENS0_15DirectoryHandleEl" => dir_read,
    "_ZN2nn2fs22GetDirectoryEntryCountEPlNS0_15DirectoryHandleE" => dir_count,
    "_ZN2nn2fs14CloseDirectoryENS0_15DirectoryHandleE" => dir_close,
    "_ZN2nn2fs13MountSaveDataEPKcRKNS_7account3UidE" => mount_save,
    "_ZN2nn2fs21MountSaveDataReadOnlyEPKcNS_13ApplicationIdERKNS_7account3UidE" => mount_save_ro,
    "_ZN2nn2fs18IsSaveDataExistingENS_13ApplicationIdERKNS_7account3UidE" => save_exists,
    "_ZN2nn2fs14EnsureSaveDataERKNS_7account3UidE" => ensure_save,
    "_ZN2nn2fs21MountTemporaryStorageEPKc" => mount_temp,
    "_ZN2nn2fs7UnmountEPKc" => unmount,
    "_ZN2nn2fs6CommitEPKc" => commit,
    "_ZN2nn2fs18CreateCacheStorageEill" => create_cache,
    "_ZN2nn2fs18DeleteCacheStorageEi" => delete_cache,
    "_ZN2nn2fs17MountCacheStorageEPKci" => mount_cache,
    "_ZN2nn2fs20OpenCacheStorageListEPNS0_22CacheStorageListHandleE" => open_cache_list,
    "_ZN2nn2fs20ReadCacheStorageListEPiPNS0_16CacheStorageInfoENS0_22CacheStorageListHandleEi" => read_cache_list,
    "_ZN2nn2fs21CloseCacheStorageListENS0_22CacheStorageListHandleE" => close_cache_list,
    "_ZN2nn2fs26SetPriorityOnCurrentThreadENS0_8PriorityE" => priority,
    "_ZN2nn2fs8MountRomEPKcPvm" => mount_rom,
    "_ZN2nn2fs8MountRomEPKc" => mount_rom,
    "_ZN2nn2fs22QueryMountRomCacheSizeEPm" => query_cache,
    "_ZN2nn2fs24InitializeForApplicationEv" => initialize,
];

#[derive(Debug)]
enum Error {
    Guest(fs::FsResult),
    Fault(BootFault),
}
type Result<T> = std::result::Result<T, Error>;

impl From<fs::CallError> for Error {
    fn from(detail: fs::CallError) -> Self {
        match detail {
            fs::CallError::Guest(result) => Self::Guest(result),
            _ => Self::Fault(BootFault::FileSystem { detail }),
        }
    }
}
impl From<BootFault> for Error {
    fn from(fault: BootFault) -> Self {
        Self::Fault(fault)
    }
}

fn files<T>(
    op: impl FnOnce(&mut fs::FileSystem) -> std::result::Result<T, fs::CallError>,
) -> Result<T> {
    active::with_files(|fs| Ok(op(fs)))?.map_err(Error::from)
}

fn files_read<T>(
    op: impl FnOnce(&fs::FileSystem) -> std::result::Result<T, fs::CallError>,
) -> Result<T> {
    active::with_files_read(|fs| Ok(op(fs)))?.map_err(Error::from)
}

fn run(cpu: *mut cpu::Cpu, void: bool, op: impl FnOnce(&mut cpu::Cpu, [u64; 8]) -> Result<u64>) {
    if cpu.is_null() {
        return;
    }
    // SAFETY: callbacks receive the exclusive CPU from synchronous guest dispatch.
    let cpu = unsafe { &mut *cpu };
    if active::with_rest(|rest| rest.error.is_some()) {
        return;
    }
    let mut args = [0; 8];
    args.copy_from_slice(&cpu.x[..8]);
    match op(cpu, args) {
        Ok(value) => {
            if !void {
                cpu.x[0] = value;
            }
        }
        Err(Error::Guest(result)) if !void => cpu.x[0] = u64::from(result.code()),
        Err(error) => {
            let fault = match error {
                Error::Fault(fault) => fault,
                Error::Guest(result) => BootFault::FileSystem {
                    detail: fs::CallError::Guest(result),
                },
            };
            active::with_rest(|rest| {
                if rest.error.is_none() {
                    rest.error = Some(fault);
                }
            });
        }
    }
}

macro_rules! binding {
    ($name:ident, $cpu:ident, $args:ident, $body:block) => {
        extern "C" fn $name(cpu: *mut cpu::Cpu) {
            run(cpu, false, |$cpu, $args| {
                let _ = &$cpu;
                $body
            });
        }
    };
    (void $name:ident, $cpu:ident, $args:ident, $body:block) => {
        extern "C" fn $name(cpu: *mut cpu::Cpu) {
            run(cpu, true, |$cpu, $args| {
                let _ = &$cpu;
                $body
            });
        }
    };
}

fn mem_fault(detail: memory::Error) -> Error {
    Error::Fault(BootFault::Memory { detail })
}

fn mem_writable(addr: u64, size: u64) -> Result<()> {
    active::with_space(|space| {
        if space.writable(GuestAddr::new(addr), size) {
            Ok(())
        } else {
            Err(memory::Error::NotWritable { addr, size })
        }
    })
    .map_err(mem_fault)
}

fn mem_read(cpu: &mut cpu::Cpu, addr: u64, size: usize) -> Result<Vec<u8>> {
    if size > 256 * 1024 * 1024 {
        return Err(mem_fault(memory::Error::Host {
            what: "filesystem write staging exceeds 256 MiB limit",
            addr,
            size: size as u64,
        }));
    }
    crate::graphics::admit_cpu_ranges(cpu, &[(addr, size as u64)])?;
    active::with_space(|space| {
        if !space.readable(GuestAddr::new(addr), size as u64) {
            return Err(memory::Error::Unreadable {
                addr,
                size: size as u64,
            });
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(size)
            .map_err(|_| memory::Error::Host {
                what: "filesystem buffer allocation",
                addr,
                size: size as u64,
            })?;
        bytes.resize(size, 0);
        space.read(GuestAddr::new(addr), &mut bytes)?;
        Ok(bytes)
    })
    .map_err(mem_fault)
}

fn mem_write(cpu: &mut cpu::Cpu, addr: u64, bytes: &[u8]) -> Result<()> {
    crate::graphics::admit_cpu_write_ranges(cpu, &[(addr, bytes.len() as u64)])?;
    active::with_space(|space| space.write(GuestAddr::new(addr), bytes)).map_err(mem_fault)
}

fn mem_string(cpu: &mut cpu::Cpu, addr: u64) -> Result<String> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 256];
    let mut offset = 0usize;
    while offset < fs::host::PATH_CAP {
        let at = addr
            .checked_add(offset as u64)
            .ok_or(Error::Guest(fs::FsResult::INVALID_PATH))?;
        let page_left = (memory::PAGE_SIZE - (at & (memory::PAGE_SIZE - 1))) as usize;
        let want = chunk.len().min(page_left).min(fs::host::PATH_CAP - offset);
        let bulk = active::with_space(|space| {
            if !space.readable(GuestAddr::new(at), want as u64)
                || space
                    .cpu_guard()
                    .is_some_and(|guard| guard.overlaps(at, want as u64))
            {
                return Ok(false);
            }
            space.read(GuestAddr::new(at), &mut chunk[..want])?;
            Ok(true)
        })
        .map_err(mem_fault)?;
        if bulk {
            if let Some(end) = chunk[..want].iter().position(|&byte| byte == 0) {
                bytes.extend_from_slice(&chunk[..end]);
                return String::from_utf8(bytes)
                    .map_err(|_| Error::Guest(fs::FsResult::INVALID_PATH));
            }
            bytes.extend_from_slice(&chunk[..want]);
        } else {
            for index in 0..want {
                let current = at
                    .checked_add(index as u64)
                    .ok_or(Error::Guest(fs::FsResult::INVALID_PATH))?;
                let byte = mem_read(cpu, current, 1)?[0];
                if byte == 0 {
                    return String::from_utf8(bytes)
                        .map_err(|_| Error::Guest(fs::FsResult::INVALID_PATH));
                }
                bytes.push(byte);
            }
        }
        offset += want;
    }
    Err(Error::Guest(fs::FsResult::INVALID_PATH))
}

fn mem_uid(cpu: &mut cpu::Cpu, addr: u64) -> Result<fs::AccountUid> {
    let bytes = mem_read(cpu, addr, 16)?;
    Ok(fs::AccountUid {
        low: u64::from_le_bytes(bytes[..8].try_into().unwrap()),
        high: u64::from_le_bytes(bytes[8..].try_into().unwrap()),
    })
}

fn mem_size(value: u64) -> Result<usize> {
    usize::try_from(value).map_err(|_| Error::Guest(fs::FsResult::INVALID_ARGUMENT))
}

binding!(file_open, cpu, a, {
    mem_writable(a[0], 8)?;
    let path = mem_string(cpu, a[1])?;
    let handle = files(|fs| fs.open_file(&path, a[2] as u32))?;
    mem_write(cpu, a[0], &handle.raw().to_le_bytes())?;
    Ok(0)
});
binding!(file_size, cpu, a, {
    mem_writable(a[0], 8)?;
    let size = files_read(|fs| fs.file_size(Handle::from_raw(a[1])))?;
    mem_write(cpu, a[0], &size.to_le_bytes())?;
    Ok(0)
});
binding!(void file_close, cpu, a, {
    files(|fs| fs.close_file(Handle::from_raw(a[0])))?;
    Ok(0)
});
binding!(file_read, cpu, a, {
    mem_writable(a[0], 8)?;
    read_into(cpu, a[1], a[2] as i64, a[3], a[4]).and_then(|count| {
        mem_write(cpu, a[0], &count.to_le_bytes())?;
        Ok(0)
    })
});
binding!(file_read_exact, cpu, a, {
    let count = read_into(cpu, a[0], a[1] as i64, a[2], a[3])?;
    if count != a[3] {
        return Err(Error::Guest(fs::FsResult::INVALID_ARGUMENT));
    }
    Ok(0)
});

fn read_into(cpu: &mut cpu::Cpu, handle: u64, offset: i64, addr: u64, size: u64) -> Result<u64> {
    mem_writable(addr, size)?;
    let mut buffer = vec![0; mem_size(size.min(1024 * 1024))?];
    let mut done = 0u64;
    if size == 0 {
        return files_read(|fs| fs.read(Handle::from_raw(handle), offset, &mut []));
    }
    while done < size {
        let take = (size - done).min(buffer.len() as u64) as usize;
        let at = offset
            .checked_add(
                i64::try_from(done).map_err(|_| Error::Guest(fs::FsResult::INVALID_ARGUMENT))?,
            )
            .ok_or(Error::Guest(fs::FsResult::INVALID_ARGUMENT))?;
        let count = files_read(|fs| fs.read(Handle::from_raw(handle), at, &mut buffer[..take]))?;
        mem_write(cpu, addr + done, &buffer[..count as usize])?;
        done += count;
        if count < take as u64 {
            break;
        }
    }
    Ok(done)
}

binding!(file_write, cpu, a, {
    let option = if a[4] == 0 {
        0
    } else {
        i32::from_le_bytes(mem_read(cpu, a[4], 4)?.try_into().unwrap())
    };
    let data = mem_read(cpu, a[2], mem_size(a[3])?)?;
    files(|fs| {
        fs.write(
            Handle::from_raw(a[0]),
            a[1] as i64,
            &data,
            fs::WriteOption::from_bits(option),
        )
    })?;
    Ok(0)
});
binding!(file_set_size, cpu, a, {
    files(|fs| fs.set_file_size(Handle::from_raw(a[0]), a[1] as i64))?;
    Ok(0)
});
binding!(file_flush, cpu, a, {
    files(|fs| fs.flush_file(Handle::from_raw(a[0])))?;
    Ok(0)
});
binding!(file_create, cpu, a, {
    let path = mem_string(cpu, a[0])?;
    files(|fs| fs.host.create_file(&path, a[1] as i64))?;
    Ok(0)
});
binding!(file_delete, cpu, a, {
    let path = mem_string(cpu, a[0])?;
    files(|fs| fs.host.delete_file(&path))?;
    Ok(0)
});
binding!(file_rename, cpu, a, {
    let from = mem_string(cpu, a[0])?;
    let to = mem_string(cpu, a[1])?;
    files(|fs| fs.host.rename_file(&from, &to))?;
    Ok(0)
});

binding!(dir_entry_type, cpu, a, {
    mem_writable(a[0], 4)?;
    let path = mem_string(cpu, a[1])?;
    let kind = files_read(|fs| fs.entry_type(&path))?;
    mem_write(cpu, a[0], &(kind as i32).to_le_bytes())?;
    Ok(0)
});
binding!(dir_create, cpu, a, {
    let path = mem_string(cpu, a[0])?;
    files(|fs| fs.host.create_directory(&path))?;
    Ok(0)
});
binding!(dir_delete_recursively, cpu, a, {
    let path = mem_string(cpu, a[0])?;
    files(|fs| fs.host.delete_directory_recursively(&path))?;
    Ok(0)
});
binding!(dir_open, cpu, a, {
    mem_writable(a[0], 8)?;
    let path = mem_string(cpu, a[1])?;
    let handle = files(|fs| fs.open_directory(&path, a[2] as u32))?;
    mem_write(cpu, a[0], &handle.raw().to_le_bytes())?;
    Ok(0)
});
binding!(dir_read, cpu, a, {
    mem_writable(a[0], 8)?;
    let max = a[3] as i64;
    if max < 0 {
        return Err(Error::Guest(fs::FsResult::INVALID_ARGUMENT));
    }
    let size = (max as u64)
        .checked_mul(0x310)
        .ok_or(Error::Guest(fs::FsResult::INVALID_ARGUMENT))?;
    mem_writable(a[1], size)?;
    let entries = files(|fs| fs.read_directory(Handle::from_raw(a[2]), max))?;
    for (index, entry) in entries.iter().enumerate() {
        let mut bytes = [0; 0x310];
        bytes[..769].copy_from_slice(&entry.name);
        bytes[0x304] = entry.kind as u8;
        bytes[0x308..].copy_from_slice(&entry.size.to_le_bytes());
        mem_write(cpu, a[1] + index as u64 * 0x310, &bytes)?;
    }
    mem_write(cpu, a[0], &(entries.len() as i64).to_le_bytes())?;
    Ok(0)
});
binding!(dir_count, cpu, a, {
    mem_writable(a[0], 8)?;
    let count = files_read(|fs| fs.directory_count(Handle::from_raw(a[1])))?;
    mem_write(cpu, a[0], &count.to_le_bytes())?;
    Ok(0)
});
binding!(void dir_close, cpu, a, {
    files(|fs| fs.close_directory(Handle::from_raw(a[0])))?;
    Ok(0)
});

binding!(mount_rom, cpu, a, {
    let name = mem_string(cpu, a[0])?;
    files(|fs| fs.mount_rom(&name))?;
    Ok(0)
});
binding!(query_cache, cpu, a, {
    mem_write(cpu, a[0], &0u64.to_le_bytes())?;
    Ok(0)
});
binding!(void initialize, cpu, _a, {
    files(|fs| {
        if fs.rom.image_path().is_some() {
            Ok(())
        } else {
            Err(fs::CallError::Host(fs::HostFault::Romfs))
        }
    })?;
    Ok(0)
});
binding!(mount_save, cpu, a, {
    let name = mem_string(cpu, a[0])?;
    let uid = mem_uid(cpu, a[1])?;
    files(|fs| fs.host.mount_save(&name, uid))?;
    Ok(0)
});
binding!(mount_save_ro, cpu, a, {
    let name = mem_string(cpu, a[0])?;
    let uid = mem_uid(cpu, a[2])?;
    files(|fs| {
        fs.host
            .mount_save_read_only(&name, fs::ApplicationId(a[1]), uid)
    })?;
    Ok(0)
});
binding!(save_exists, cpu, a, {
    let uid = mem_uid(cpu, a[1])?;
    Ok(u64::from(files(|fs| {
        fs.host.save_data_exists(fs::ApplicationId(a[0]), uid)
    })?))
});
binding!(ensure_save, cpu, a, {
    let uid = mem_uid(cpu, a[0])?;
    files(|fs| fs.host.ensure_save_data(uid))?;
    Ok(0)
});
binding!(mount_temp, cpu, a, {
    let name = mem_string(cpu, a[0])?;
    files(|fs| fs.host.mount_temporary(&name))?;
    Ok(0)
});
binding!(void unmount, cpu, a, {
    let name = mem_string(cpu, a[0])?;
    files(|fs| fs.unmount(&name))?;
    Ok(0)
});
binding!(commit, cpu, a, {
    let name = mem_string(cpu, a[0])?;
    files(|fs| fs.host.commit(&name))?;
    Ok(0)
});
binding!(create_cache, cpu, a, {
    files(|fs| fs.host.create_cache(a[0] as i32, a[1] as i64, a[2] as i64))?;
    Ok(0)
});
binding!(delete_cache, cpu, a, {
    files(|fs| fs.host.delete_cache(a[0] as i32))?;
    Ok(0)
});
binding!(mount_cache, cpu, a, {
    let name = mem_string(cpu, a[0])?;
    files(|fs| fs.host.mount_cache(&name, a[1] as i32))?;
    Ok(0)
});
binding!(open_cache_list, cpu, a, {
    mem_writable(a[0], 8)?;
    let handle = files(|fs| fs.host.open_cache_list())?;
    mem_write(cpu, a[0], &handle.to_le_bytes())?;
    Ok(0)
});
binding!(read_cache_list, cpu, a, {
    mem_writable(a[0], 4)?;
    let max = a[3] as i32;
    if max < 0 {
        return Err(Error::Guest(fs::FsResult::INVALID_ARGUMENT));
    }
    mem_writable(a[1], max as u64 * 0x20)?;
    let entries = files(|fs| fs.host.read_cache_list(a[2], max))?;
    for (index, entry) in entries.iter().enumerate() {
        let mut bytes = [0; 0x20];
        bytes[..4].copy_from_slice(&entry.index.to_le_bytes());
        mem_write(cpu, a[1] + index as u64 * 0x20, &bytes)?;
    }
    mem_write(cpu, a[0], &(entries.len() as i32).to_le_bytes())?;
    Ok(0)
});
binding!(void close_cache_list, cpu, a, {
    files(|fs| fs.host.close_cache_list(a[0]))?;
    Ok(0)
});
binding!(void priority, cpu, a, {
    files(|fs| {
        fs.host.set_priority(a[0] as i32);
        Ok(())
    })?;
    Ok(0)
});
