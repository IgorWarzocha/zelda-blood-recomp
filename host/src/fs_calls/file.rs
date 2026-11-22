use super::memory as mem;
use super::{binding, files, files_read};
use fs::Handle;

binding!(open, cpu, a, {
    mem::writable(a[0], 8)?;
    let path = mem::string(cpu, a[1])?;
    let handle = files(|fs| fs.open_file(&path, a[2] as u32))?;
    mem::write(cpu, a[0], &handle.raw().to_le_bytes())?;
    static TRACE_ASSETS: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        std::env::var_os("ZELDA_TRACE_AREA_ASSETS").as_deref() == Some("1".as_ref())
    });
    if *TRACE_ASSETS && handle.is_romfs_file() {
        eprintln!("area.asset_open path={path:?}");
    }
    Ok(0)
});
binding!(size, cpu, a, {
    mem::writable(a[0], 8)?;
    let size = files_read(|fs| fs.file_size(Handle::from_raw(a[1])))?;
    mem::write(cpu, a[0], &size.to_le_bytes())?;
    Ok(0)
});
binding!(void close, cpu, a, {
    files(|fs| fs.close_file(Handle::from_raw(a[0])))?;
    Ok(0)
});
binding!(read, cpu, a, {
    mem::writable(a[0], 8)?;
    read_into(cpu, a[1], a[2] as i64, a[3], a[4]).and_then(|count| {
        mem::write(cpu, a[0], &count.to_le_bytes())?;
        Ok(0)
    })
});
binding!(read_exact, cpu, a, {
    let count = read_into(cpu, a[0], a[1] as i64, a[2], a[3])?;
    if count != a[3] {
        return Err(super::Error::Guest(fs::FsResult::INVALID_ARGUMENT));
    }
    Ok(0)
});

fn read_into(
    cpu: &mut cpu::Cpu,
    handle: u64,
    offset: i64,
    addr: u64,
    size: u64,
) -> super::Result<u64> {
    mem::writable(addr, size)?;
    // Bounded staging prevents guest-controlled allocation, while file reads
    // and guest writes still pass through their authoritative owners.
    let mut buffer = vec![0; mem::size(size.min(1024 * 1024))?];
    let mut done = 0u64;
    if size == 0 {
        return files_read(|fs| fs.read(Handle::from_raw(handle), offset, &mut []));
    }
    while done < size {
        let take = (size - done).min(buffer.len() as u64) as usize;
        let at = offset
            .checked_add(
                i64::try_from(done)
                    .map_err(|_| super::Error::Guest(fs::FsResult::INVALID_ARGUMENT))?,
            )
            .ok_or(super::Error::Guest(fs::FsResult::INVALID_ARGUMENT))?;
        let count = files_read(|fs| fs.read(Handle::from_raw(handle), at, &mut buffer[..take]))?;
        mem::write(cpu, addr + done, &buffer[..count as usize])?;
        done += count;
        if count < take as u64 {
            break;
        }
    }
    Ok(done)
}

binding!(write, cpu, a, {
    // WriteOption is passed by reference, not in x4 itself.
    let option = if a[4] == 0 {
        0
    } else {
        i32::from_le_bytes(mem::read(cpu, a[4], 4)?.try_into().unwrap())
    };
    // Copy the complete source before changing a save: a bad source must not
    // partially mutate the working copy.
    let data = mem::read(cpu, a[2], mem::size(a[3])?)?;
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
binding!(set_size, cpu, a, {
    files(|fs| fs.set_file_size(Handle::from_raw(a[0]), a[1] as i64))?;
    Ok(0)
});
binding!(flush, cpu, a, {
    files(|fs| fs.flush_file(Handle::from_raw(a[0])))?;
    Ok(0)
});
binding!(create, cpu, a, {
    let path = mem::string(cpu, a[0])?;
    files(|fs| fs.host.create_file(&path, a[1] as i64))?;
    Ok(0)
});
binding!(delete, cpu, a, {
    let path = mem::string(cpu, a[0])?;
    files(|fs| fs.host.delete_file(&path))?;
    Ok(0)
});
binding!(rename, cpu, a, {
    let from = mem::string(cpu, a[0])?;
    let to = mem::string(cpu, a[1])?;
    files(|fs| fs.host.rename_file(&from, &to))?;
    Ok(0)
});
