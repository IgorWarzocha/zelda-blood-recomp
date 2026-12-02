use std::fs::{File, OpenOptions};
use std::io::{self, Cursor, Write};
use std::os::unix::fs::OpenOptionsExt;

use input::sdk::{NpadPublication, Operation};

pub(super) struct Capture {
    file: File,
    ordinal: u64,
}

pub(super) fn operation_name(operation: Operation) -> Option<&'static str> {
    Some(match operation {
        Operation::FullKeyStates => "FullKey",
        Operation::HandheldStates => "Handheld",
        Operation::JoyDualStates => "JoyDual",
        Operation::JoyLeftStates => "JoyLeft",
        Operation::JoyRightStates => "JoyRight",
        _ => return None,
    })
}

impl Capture {
    pub(super) fn open() -> io::Result<Option<Self>> {
        let Some(path) = std::env::var_os("ZELDA_NPAD_PUBLICATION") else {
            return Ok(None);
        };
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        writeln!(
            file,
            "# zelda-npad-publication-v2 counter_hz={}",
            crate::boot::ticks::HZ
        )?;
        file.write_all(
            b"ordinal\tguest_counter\toperation\tselected_id\trequested\treturned\tstatus\tpayload\tmonotonic_before_ns\tmonotonic_after_ns\n",
        )?;
        eprintln!(
            "npad: recording publications to {}",
            std::path::Path::new(&path).display()
        );
        Ok(Some(Self { file, ordinal: 0 }))
    }

    pub(super) fn record(
        &mut self,
        [before, after]: [u64; 2],
        counter: Option<u64>,
        operation: &str,
        requested: i32,
        publication: NpadPublication,
    ) -> io::Result<()> {
        let mut buf = [0; 224];
        let mut row = Cursor::new(buf.as_mut_slice());
        self.ordinal += 1;
        write!(row, "{}\t", self.ordinal)?;
        match counter {
            Some(tick) => write!(row, "{tick}\t")?,
            None => row.write_all(b"-\t")?,
        }
        write!(row, "{operation}\t")?;
        match publication {
            NpadPublication::IdReadFailed => write!(row, "-\t{requested}\t-\tid_read_failed\t-")?,
            NpadPublication::Empty(id) => write!(row, "{id}\t{requested}\t0\tok\t-")?,
            NpadPublication::WriteFailed(id) => {
                write!(row, "{id}\t{requested}\t-\twrite_failed\t-")?
            }
            NpadPublication::Published(id, bytes) => {
                write!(row, "{id}\t{requested}\t1\tok\t")?;
                for byte in bytes {
                    write!(row, "{byte:02x}")?;
                }
            }
        }
        writeln!(row, "\t{before}\t{after}")?;
        let len = row.position() as usize;
        // The runner may stop the host by signal, so don't retain a userspace tail.
        self.file.write_all(&buf[..len])
    }
}
