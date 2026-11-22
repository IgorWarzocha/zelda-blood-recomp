use super::memory as mem;
use super::{binding, files, files_read};
use fs::Handle;

binding!(entry_type, cpu, a, {
    mem::writable(a[0], 4)?;
    let path = mem::string(cpu, a[1])?;
    let kind = files_read(|fs| fs.entry_type(&path))?;
    mem::write(cpu, a[0], &(kind as i32).to_le_bytes())?;
    Ok(0)
});
binding!(create, cpu, a, {
    let path = mem::string(cpu, a[0])?;
    files(|fs| fs.host.create_directory(&path))?;
    Ok(0)
});
binding!(delete_recursively, cpu, a, {
    let path = mem::string(cpu, a[0])?;
    files(|fs| fs.host.delete_directory_recursively(&path))?;
    Ok(0)
});
binding!(open, cpu, a, {
    mem::writable(a[0], 8)?;
    let path = mem::string(cpu, a[1])?;
    let handle = files(|fs| fs.open_directory(&path, a[2] as u32))?;
    mem::write(cpu, a[0], &handle.raw().to_le_bytes())?;
    Ok(0)
});
binding!(read, cpu, a, {
    mem::writable(a[0], 8)?;
    let max = a[3] as i64;
    if max < 0 {
        return Err(super::Error::Guest(fs::FsResult::INVALID_ARGUMENT));
    }
    let size = (max as u64)
        .checked_mul(0x310)
        .ok_or(super::Error::Guest(fs::FsResult::INVALID_ARGUMENT))?;
    mem::writable(a[1], size)?;
    let entries = files(|fs| fs.read_directory(Handle::from_raw(a[2]), max))?;
    for (index, entry) in entries.iter().enumerate() {
        let mut bytes = [0; 0x310];
        bytes[..769].copy_from_slice(&entry.name);
        bytes[0x304] = entry.kind as u8;
        bytes[0x308..].copy_from_slice(&entry.size.to_le_bytes());
        mem::write(cpu, a[1] + index as u64 * 0x310, &bytes)?;
    }
    mem::write(cpu, a[0], &(entries.len() as i64).to_le_bytes())?;
    Ok(0)
});
binding!(count, cpu, a, {
    mem::writable(a[0], 8)?;
    let count = files_read(|fs| fs.directory_count(Handle::from_raw(a[1])))?;
    mem::write(cpu, a[0], &count.to_le_bytes())?;
    Ok(0)
});
binding!(void close, cpu, a, {
    files(|fs| fs.close_directory(Handle::from_raw(a[0])))?;
    Ok(0)
});
