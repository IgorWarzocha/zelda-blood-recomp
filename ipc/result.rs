/// Guest-visible result. Module is the low 9 bits, description is the rest,
/// matching `RT_RESULT` in the C runtime.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResultCode(pub u32);

impl ResultCode {
    pub const OK: Self = Self(0);
    /// Kernel invalid handle (`IPC_R_BAD_HANDLE`).
    pub const BAD_HANDLE: Self = Self(0xE401);
    /// Unknown command (`IPC_R_UNKNOWN_COMMAND`).
    pub const UNKNOWN_COMMAND: Self = Self(0xF601);
    /// `CreateTransferMemory` rejected the size (`R_INVALID_SIZE`).
    pub const INVALID_SIZE: Self = Self(0xCA01);
    /// `CreateTransferMemory` rejected the address (`R_INVALID_ADDRESS`).
    pub const INVALID_ADDRESS: Self = Self(0xCC01);

    pub const fn from_parts(module: u32, description: u32) -> Self {
        Self(module | (description << 9))
    }

    pub const fn module(self) -> u32 {
        self.0 & 0x1ff
    }

    pub const fn description(self) -> u32 {
        self.0 >> 9
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_match_rt_result() {
        let code = ResultCode::from_parts(141, 7);
        assert_eq!(code.module(), 141);
        assert_eq!(code.description(), 7);
        assert_eq!(code.0, 141 | (7 << 9));
    }
}
