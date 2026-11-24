//! One CPU budget covers module admission, worker code generation and ELF
//! publication. The link driver lends the same pipe to every module process.
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{FileTypeExt, MetadataExt},
    sync::{Arc, Condvar, Mutex},
};

#[derive(Clone)]
pub struct NativeJobs {
    count: usize,
    budget: Arc<Budget>,
    outputs: Arc<Budget>,
}

enum Budget {
    Local {
        available: Mutex<usize>,
        returned: Condvar,
    },
    Shared {
        read: File,
        write: File,
    },
}

pub struct NativePermit {
    budget: Arc<Budget>,
}

impl NativeJobs {
    pub fn new(count: usize) -> Result<Self, String> {
        if count == 0 {
            return Err("native worker count must be positive".into());
        }
        let local = |available| {
            Arc::new(Budget::Local {
                available: Mutex::new(available),
                returned: Condvar::new(),
            })
        };
        Ok(Self {
            count,
            budget: local(count),
            outputs: local(count.saturating_mul(64).min(4096)),
        })
    }

    pub fn available() -> usize {
        std::thread::available_parallelism().map_or(1, usize::from)
    }

    /// The driver created and populated this inherited pipe before spawning
    /// any modules. Reopening the descriptors gives this owner its own handles.
    pub fn inherited(count: usize, descriptors: [u32; 4]) -> Result<Self, String> {
        if count == 0 || descriptors.iter().any(|&fd| fd < 3) {
            return Err("invalid native jobserver descriptors or worker count".into());
        }
        let [read, write, output_read, output_write] = descriptors;
        let (budget, cpu_pipe) = shared(read, write)?;
        let (outputs, output_pipe) = shared(output_read, output_write)?;
        if cpu_pipe == output_pipe {
            return Err("native CPU and output credits require separate pipes".into());
        }
        Ok(Self {
            count,
            budget,
            outputs,
        })
    }

    /// Bound accepted regions separately from CPU use. A completed suffix may
    /// wait for an earlier core while other workers use the returned CPU credit.
    pub(super) fn reserve_output(&self) -> Result<NativePermit, String> {
        acquire(&self.outputs)
    }

    pub fn count(&self) -> usize {
        self.count
    }

    pub fn acquire(&self) -> Result<NativePermit, String> {
        acquire(&self.budget)
    }
}

fn shared(read: u32, write: u32) -> Result<(Arc<Budget>, (u64, u64)), String> {
    if read == write {
        return Err("native jobserver pipe ends alias".into());
    }
    let read = File::open(format!("/proc/self/fd/{read}")).map_err(|e| e.to_string())?;
    let write = OpenOptions::new()
        .write(true)
        .open(format!("/proc/self/fd/{write}"))
        .map_err(|e| e.to_string())?;
    let r = read.metadata().map_err(|e| e.to_string())?;
    let w = write.metadata().map_err(|e| e.to_string())?;
    if !r.file_type().is_fifo() || r.dev() != w.dev() || r.ino() != w.ino() {
        return Err("native jobserver descriptors do not name one pipe".into());
    }
    Ok((Arc::new(Budget::Shared { read, write }), (r.dev(), r.ino())))
}

fn acquire(budget: &Arc<Budget>) -> Result<NativePermit, String> {
    match &**budget {
        Budget::Local {
            available,
            returned,
        } => {
            let mut free = available.lock().unwrap();
            while *free == 0 {
                free = returned.wait(free).unwrap();
            }
            *free -= 1;
        }
        Budget::Shared { read, .. } => {
            let mut token = [0];
            (&*read)
                .read_exact(&mut token)
                .map_err(|e| format!("native permit: {e}"))?;
        }
    }
    Ok(NativePermit {
        budget: Arc::clone(budget),
    })
}

impl Drop for NativePermit {
    fn drop(&mut self) {
        match &*self.budget {
            Budget::Local {
                available,
                returned,
            } => {
                *available.lock().unwrap() += 1;
                returned.notify_one();
            }
            Budget::Shared { write, .. } => {
                // This Arc also retains a reader, so normal return cannot
                // encounter a closed pipe while a worker still owns a permit.
                if let Err(error) = (&*write).write_all(&[1]) {
                    eprintln!("native permit return failed: {error}");
                }
            }
        }
    }
}
