use std::collections::HashMap;

use crate::command::CommandBuffer;
use crate::record::{
    Barrier, Body, CommandHandle, Error, GuestAddr, Operand, SYNC_MAGIC, SyncState,
};
use crate::recording::{Recordings, SubmitIo};

pub(super) fn guest(value: u64) -> GuestAddr {
    GuestAddr::new(value)
}

pub(super) fn barrier() -> Body {
    Body::Barrier(Barrier { bits: 1 })
}

pub(super) fn sync_state(fenced: u32, fence: u64) -> SyncState {
    SyncState {
        magic: SYNC_MAGIC,
        fenced,
        fence,
    }
}

pub(super) fn record(
    cmd: &mut CommandBuffer,
    recordings: &Recordings,
    emit: impl FnOnce(&mut CommandBuffer),
) -> CommandHandle {
    cmd.begin_recording(|_, _| {});
    emit(cmd);
    cmd.end_recording(recordings, |_, _| {}).unwrap()
}

pub(super) fn with_control(base: u64, size: u64) -> (Recordings, CommandBuffer) {
    let recordings = Recordings::new();
    let mut cmd = CommandBuffer::new();
    cmd.initialize(guest(1));
    cmd.add_command_memory(Some(guest(0x1000)), 0, 1 << 20);
    cmd.add_control_memory(&recordings, guest(base), size);
    (recordings, cmd)
}

pub(super) fn bind_word(records: &[Body]) -> u64 {
    for record in records {
        if let Body::BindTex(bind) = record {
            return match &bind.handles {
                Operand::Deferred { captured, .. } | Operand::Immediate(captured) => captured[0],
            };
        }
    }
    panic!("recording has no texture bind");
}

pub(super) struct Mem {
    pub(super) log: Vec<String>,
    pub(super) handles: HashMap<u64, Vec<u64>>,
    pub(super) bytes: HashMap<u64, Vec<u8>>,
    pub(super) syncs: HashMap<u64, SyncState>,
    pub(super) done: u64,
    pub(super) defer: bool,
    pub(super) fail_wait: bool,
    pub(super) waits: Vec<u64>,
    pub(super) on_wait: Option<Box<dyn FnMut() -> Result<(), Error>>>,
}

impl Mem {
    pub(super) fn new() -> Self {
        Self {
            log: Vec::new(),
            handles: HashMap::new(),
            bytes: HashMap::new(),
            syncs: HashMap::new(),
            done: 0,
            defer: false,
            fail_wait: false,
            waits: Vec::new(),
            on_wait: None,
        }
    }
}

impl SubmitIo for Mem {
    fn read_handles(&mut self, source: GuestAddr, count: usize) -> Result<Vec<u64>, Error> {
        self.log.push("read-handles".to_string());
        let values = self
            .handles
            .get(&source.value())
            .ok_or(Error::InvalidDeferred)?;
        if values.len() < count {
            return Err(Error::InvalidDeferred);
        }
        Ok(values[..count].to_vec())
    }

    fn read_bytes(&mut self, source: GuestAddr, len: usize) -> Result<Vec<u8>, Error> {
        self.log.push("read-bytes".to_string());
        let bytes = self
            .bytes
            .get(&source.value())
            .ok_or(Error::InvalidDeferred)?;
        if bytes.len() < len {
            return Err(Error::InvalidDeferred);
        }
        Ok(bytes[..len].to_vec())
    }

    fn read_sync(&mut self, sync: GuestAddr) -> Result<SyncState, Error> {
        self.log.push("read-sync".to_string());
        self.syncs
            .get(&sync.value())
            .copied()
            .ok_or(Error::InvalidSync)
    }

    fn fence_done(&mut self) -> u64 {
        self.done
    }

    fn wait_fence(&mut self, target: u64) -> Result<(), Error> {
        self.log.push(format!("wait {target}"));
        self.waits.push(target);
        if let Some(mut hook) = self.on_wait.take() {
            let result = hook();
            self.on_wait = Some(hook);
            result?;
        }
        if self.fail_wait {
            Err(Error::FenceWait)
        } else {
            Ok(())
        }
    }

    fn defer_wait(&mut self, _handles: &[CommandHandle], _target: u64) -> bool {
        self.log.push("defer".to_string());
        self.defer
    }
}
