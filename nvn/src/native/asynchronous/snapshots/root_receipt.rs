//! Selected-source facts already observed while preparing a real command.
use super::super::super::virtual_pool::PoolInfo;
use std::sync::OnceLock;

pub(in crate::native) const LIMIT: usize = 512;

pub(in crate::native) fn selected(identity: [u8; 32]) -> bool {
    static SOURCE: OnceLock<Option<[u8; 32]>> = OnceLock::new();
    SOURCE
        .get_or_init(|| {
            let value = std::env::var("ZELDA_NATIVE_FAULT_SOURCE").ok()?;
            if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let mut bytes = [0; 32];
            for (index, byte) in bytes.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16).ok()?;
            }
            Some(bytes)
        })
        .as_ref()
        == Some(&identity)
}

#[derive(Clone)]
pub(in crate::native) struct Receipt {
    pub instruction: u32,
    pub bank: u8,
    pub byte: u32,
    pub access: u32,
    pub width: u32,
    pub hop: u8,
    pub pointer: Option<u64>,
    pub range: Option<(u64, u64)>,
    pub pool: Option<PoolInfo>,
    pub declared: bool,
    pub captured_cpu: bool,
    pub capture: &'static str,
    pub replay: &'static str,
    pub replay_pointer: Option<u64>,
    pub admitted: &'static str,
    pub admitted_span: Option<(u64, u64, u64, u32)>,
}

impl std::fmt::Debug for Receipt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RootReceipt")
            .field("instruction", &self.instruction)
            .field("bank", &self.bank)
            .field("byte", &self.byte)
            .field("access", &self.access)
            .field("width", &self.width)
            .field("hop", &self.hop)
            .field("pointer", &self.pointer)
            .field("range_start_size", &self.range)
            .field("pool", &self.pool)
            .field("declared", &self.declared)
            .field("queued_cpu_candidate", &self.captured_cpu)
            .field("capture", &self.capture)
            .field("replay", &self.replay)
            .field("replay_pointer", &self.replay_pointer)
            .field("admitted", &self.admitted)
            .field(
                "admitted_span_guest_physical_size_access",
                &self.admitted_span,
            )
            .finish()
    }
}

impl Receipt {
    pub(in crate::native) fn new(root: &shader::native::GlobalRoot) -> Self {
        Self {
            instruction: root.instruction,
            bank: root.bank,
            byte: root.byte,
            access: root.access,
            width: root.extent.bytes,
            hop: 0,
            pointer: None,
            range: None,
            pool: None,
            declared: false,
            captured_cpu: false,
            capture: "root-unavailable",
            replay: "not-evaluated",
            replay_pointer: None,
            admitted: "not-evaluated",
            admitted_span: None,
        }
    }
}
