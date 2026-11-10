use super::{directory as d, file as f, storage as s};
use host_cb::HostEntry;

macro_rules! entries {
    ($($name:literal => $function:path),* $(,)?) => {
        &[$(HostEntry { name: $name, function: $function }),*]
    };
}

pub(crate) static OVERRIDES: &[HostEntry] = entries![
    "_ZN2nn2fs8OpenFileEPNS0_10FileHandleEPKci" => f::open,
    "_ZN2nn2fs11GetFileSizeEPlNS0_10FileHandleE" => f::size,
    "_ZN2nn2fs9CloseFileENS0_10FileHandleE" => f::close,
    "_ZN2nn2fs12GetEntryTypeEPNS0_18DirectoryEntryTypeEPKc" => d::entry_type,
    "_ZN2nn2fs8ReadFileEPmNS0_10FileHandleElPvm" => f::read,
    "_ZN2nn2fs8ReadFileEPmNS0_10FileHandleElPvmRKNS0_10ReadOptionE" => f::read,
    "_ZN2nn2fs8ReadFileENS0_10FileHandleElPvm" => f::read_exact,
    "_ZN2nn2fs9WriteFileENS0_10FileHandleElPKvmRKNS0_11WriteOptionE" => f::write,
    "_ZN2nn2fs11SetFileSizeENS0_10FileHandleEl" => f::set_size,
    "_ZN2nn2fs9FlushFileENS0_10FileHandleE" => f::flush,
    "_ZN2nn2fs10CreateFileEPKcl" => f::create,
    "_ZN2nn2fs10DeleteFileEPKc" => f::delete,
    "_ZN2nn2fs10RenameFileEPKcS2_" => f::rename,
    "_ZN2nn2fs15CreateDirectoryEPKc" => d::create,
    "_ZN2nn2fs26DeleteDirectoryRecursivelyEPKc" => d::delete_recursively,
    "_ZN2nn2fs13OpenDirectoryEPNS0_15DirectoryHandleEPKci" => d::open,
    "_ZN2nn2fs13ReadDirectoryEPlPNS0_14DirectoryEntryENS0_15DirectoryHandleEl" => d::read,
    "_ZN2nn2fs22GetDirectoryEntryCountEPlNS0_15DirectoryHandleE" => d::count,
    "_ZN2nn2fs14CloseDirectoryENS0_15DirectoryHandleE" => d::close,
    "_ZN2nn2fs13MountSaveDataEPKcRKNS_7account3UidE" => s::mount_save,
    "_ZN2nn2fs21MountSaveDataReadOnlyEPKcNS_13ApplicationIdERKNS_7account3UidE" => s::mount_save_ro,
    "_ZN2nn2fs18IsSaveDataExistingENS_13ApplicationIdERKNS_7account3UidE" => s::save_exists,
    "_ZN2nn2fs14EnsureSaveDataERKNS_7account3UidE" => s::ensure_save,
    "_ZN2nn2fs21MountTemporaryStorageEPKc" => s::mount_temp,
    "_ZN2nn2fs7UnmountEPKc" => s::unmount,
    "_ZN2nn2fs6CommitEPKc" => s::commit,
    "_ZN2nn2fs18CreateCacheStorageEill" => s::create_cache,
    "_ZN2nn2fs18DeleteCacheStorageEi" => s::delete_cache,
    "_ZN2nn2fs17MountCacheStorageEPKci" => s::mount_cache,
    "_ZN2nn2fs20OpenCacheStorageListEPNS0_22CacheStorageListHandleE" => s::open_cache_list,
    "_ZN2nn2fs20ReadCacheStorageListEPiPNS0_16CacheStorageInfoENS0_22CacheStorageListHandleEi" => s::read_cache_list,
    "_ZN2nn2fs21CloseCacheStorageListENS0_22CacheStorageListHandleE" => s::close_cache_list,
    "_ZN2nn2fs26SetPriorityOnCurrentThreadENS0_8PriorityE" => s::priority,
    "_ZN2nn2fs8MountRomEPKcPvm" => s::mount_rom,
    "_ZN2nn2fs8MountRomEPKc" => s::mount_rom,
    "_ZN2nn2fs22QueryMountRomCacheSizeEPm" => s::query_cache,
    "_ZN2nn2fs24InitializeForApplicationEv" => s::initialize,
];
