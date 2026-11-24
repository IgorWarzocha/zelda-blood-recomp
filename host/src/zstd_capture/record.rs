//! Private original bytes. No payload is printed or written to repository docs.
use super::plan::{Bytes, Decline};
use cpu::Cpu;
use std::{
    fs::OpenOptions,
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::OnceLock,
};

pub struct Registers {
    pub bytes: Vec<u8>,
    pub result: u64,
    pub published_pc: u64,
    pub link_register: u64,
}

impl Registers {
    pub fn capture(cpu: &Cpu) -> Self {
        let mut bytes = Vec::with_capacity(872);
        for value in cpu.x {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        for value in [
            cpu.sp,
            cpu.pc,
            cpu.nzcv,
            cpu.tpidr,
            cpu.tpidrro,
            cpu.excl_addr,
            cpu.excl_val,
            cpu.thread as u64,
            cpu.fpcr,
            cpu.fpsr,
            cpu.excl_val_hi,
            cpu.guest_jumps as u64,
            cpu.gpu_operand_page,
        ] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        for value in cpu.v {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        Self {
            bytes,
            result: cpu.x[0],
            published_pc: cpu.pc,
            link_register: cpu.x[30],
        }
    }
}

pub struct Record {
    pub entry: u64,
    pub before: Registers,
    pub memory: Result<Vec<Bytes>, Decline>,
    pub after: OnceLock<Returned>,
}

pub struct Returned {
    pub registers: Registers,
    pub memory: Result<Vec<Bytes>, Decline>,
}

pub fn create(path: &Path) -> io::Result<std::fs::File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

fn number(out: &mut impl Write, value: u64) -> io::Result<()> {
    out.write_all(&value.to_le_bytes())
}

fn blob(out: &mut impl Write, value: &[u8]) -> io::Result<()> {
    number(out, value.len() as u64)?;
    out.write_all(value)
}

fn memory(out: &mut impl Write, bytes: &Result<Vec<Bytes>, Decline>) -> io::Result<()> {
    match bytes {
        Err(reason) => {
            number(out, 0)?;
            blob(out, reason.name().as_bytes())
        }
        Ok(spans) => {
            number(out, 1)?;
            number(out, spans.len() as u64)?;
            for span in spans {
                blob(out, span.label.as_bytes())?;
                number(out, span.address)?;
                number(out, span.identity.reservation() as u64)?;
                number(out, span.identity.offset)?;
                number(out, span.identity.topology)?;
                blob(out, &span.data)?;
            }
            Ok(())
        }
    }
}

pub fn write(path: &Path, id: usize, record: &Record) -> io::Result<()> {
    let mut out = io::BufWriter::new(create(path)?);
    out.write_all(b"ZSTDCAP1")?;
    number(&mut out, id as u64)?;
    number(&mut out, record.entry)?;
    blob(&mut out, &record.before.bytes)?;
    memory(&mut out, &record.memory)?;
    if let Some(returned) = record.after.get() {
        number(&mut out, 1)?;
        blob(&mut out, &returned.registers.bytes)?;
        memory(&mut out, &returned.memory)?;
    } else {
        // Stop, native process fault, longjmp or a callback panic can leave
        // this incomplete. Never manufacture the missing return or mutations.
        number(&mut out, 0)?;
    }
    out.flush()
}
