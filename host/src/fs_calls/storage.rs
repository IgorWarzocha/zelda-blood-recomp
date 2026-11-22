use super::memory as mem;
use super::{binding, files};

binding!(mount_rom, cpu, a, {
    let name = mem::string(cpu, a[0])?;
    files(|fs| fs.mount_rom(&name))?;
    Ok(0)
});
binding!(query_cache, cpu, a, {
    mem::write(cpu, a[0], &0u64.to_le_bytes())?;
    Ok(0)
});
binding!(void initialize, cpu, _a, {
    // The parent has already validated and opened the prepared image.
    files(|fs| if fs.rom.image_path().is_some() { Ok(()) }
        else { Err(fs::CallError::Host(fs::HostFault::Romfs)) })?;
    Ok(0)
});
binding!(mount_save, cpu, a, {
    let name = mem::string(cpu, a[0])?;
    let uid = mem::uid(cpu, a[1])?;
    files(|fs| fs.host.mount_save(&name, uid))?;
    Ok(0)
});
binding!(mount_save_ro, cpu, a, {
    let name = mem::string(cpu, a[0])?;
    let uid = mem::uid(cpu, a[2])?;
    files(|fs| {
        fs.host
            .mount_save_read_only(&name, fs::ApplicationId(a[1]), uid)
    })?;
    Ok(0)
});
binding!(save_exists, cpu, a, {
    let uid = mem::uid(cpu, a[1])?;
    Ok(u64::from(files(|fs| {
        fs.host.save_data_exists(fs::ApplicationId(a[0]), uid)
    })?))
});
binding!(ensure_save, cpu, a, {
    let uid = mem::uid(cpu, a[0])?;
    files(|fs| fs.host.ensure_save_data(uid))?;
    Ok(0)
});
binding!(mount_temp, cpu, a, {
    let name = mem::string(cpu, a[0])?;
    files(|fs| fs.host.mount_temporary(&name))?;
    Ok(0)
});
binding!(void unmount, cpu, a, {
    let name = mem::string(cpu, a[0])?;
    files(|fs| fs.unmount(&name))?;
    Ok(0)
});
binding!(commit, cpu, a, {
    let name = mem::string(cpu, a[0])?;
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
    let name = mem::string(cpu, a[0])?;
    files(|fs| fs.host.mount_cache(&name, a[1] as i32))?;
    Ok(0)
});
binding!(open_cache_list, cpu, a, {
    mem::writable(a[0], 8)?;
    let handle = files(|fs| fs.host.open_cache_list())?;
    mem::write(cpu, a[0], &handle.to_le_bytes())?;
    Ok(0)
});
binding!(read_cache_list, cpu, a, {
    mem::writable(a[0], 4)?;
    let max = a[3] as i32;
    if max < 0 {
        return Err(super::Error::Guest(fs::FsResult::INVALID_ARGUMENT));
    }
    mem::writable(a[1], max as u64 * 0x20)?;
    let entries = files(|fs| fs.host.read_cache_list(a[2], max))?;
    for (index, entry) in entries.iter().enumerate() {
        let mut bytes = [0; 0x20];
        bytes[..4].copy_from_slice(&entry.index.to_le_bytes());
        mem::write(cpu, a[1] + index as u64 * 0x20, &bytes)?;
    }
    mem::write(cpu, a[0], &(entries.len() as i32).to_le_bytes())?;
    Ok(0)
});
binding!(void close_cache_list, cpu, a, {
    files(|fs| fs.host.close_cache_list(a[0]))?;
    Ok(0)
});
binding!(void priority, cpu, a, {
    files(|fs| { fs.host.set_priority(a[0] as i32); Ok(()) })?;
    Ok(0)
});
