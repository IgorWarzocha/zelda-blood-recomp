//! The seal report, and the line where this host stops.

use std::io::{self, Write};
use std::path::Path;

use rt_module::{GuestAddr, LoadedModule};

pub fn write(
    out: &mut dyn Write,
    dir: &Path,
    loaded: &[LoadedModule],
) -> Result<(), crate::error::Error> {
    write_report(out, dir, loaded).map_err(|err| crate::error::Error::Report(err.to_string()))
}

fn write_report(out: &mut dyn Write, dir: &Path, loaded: &[LoadedModule]) -> io::Result<()> {
    writeln!(
        out,
        "sealed {} modules from {}",
        loaded.len(),
        dir.display()
    )?;
    for module in loaded {
        write_module(out, module)?;
    }
    writeln!(out, "stop after seal")?;
    writeln!(out, "guest mapping was not started")?;
    writeln!(out, "DT_INIT was not called")?;
    writeln!(out, "nnMain was not called")?;
    writeln!(out, "a window was not opened")?;
    writeln!(out, "a Vulkan frame was not presented")?;
    out.flush()
}

fn write_module(out: &mut dyn Write, module: &LoadedModule) -> io::Result<()> {
    let record = &module.module;
    write!(out, "{}", record.name)?;
    write!(out, " base={:#x}", record.base.get())?;
    write!(out, " size={:#x}", record.size)?;
    write!(out, " text_end={:#x}", record.text_end)?;
    write!(out, " data_off={:#x}", record.data_off)?;
    write!(out, " init=")?;
    write_addr(out, record.init)?;
    write!(out, " init_array=")?;
    write_addr(out, record.init_array)?;
    write!(out, " init_array_size={:#x}", record.init_array_size)?;
    write!(out, " ctor_flag=")?;
    write_addr(out, record.ctor_flag)?;
    writeln!(out)
}

fn write_addr(out: &mut dyn Write, addr: Option<GuestAddr>) -> io::Result<()> {
    match addr {
        Some(addr) => write!(out, "{:#x}", addr.get()),
        None => write!(out, "none"),
    }
}
