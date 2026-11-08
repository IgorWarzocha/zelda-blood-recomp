//! General-purpose and vector register indices, and their AAPCS64 classes.
//!
//! x31 is not a register. SP is `Cpu.sp`, not an index here.

/// `Cpu.x` index. x0-x30.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Gpr(pub(crate) u8);

impl Gpr {
    pub const X0: Self = Self(0);
    pub const X7: Self = Self(7);
    pub const X8: Self = Self(8);
    pub const X18: Self = Self(18);
    pub const X19: Self = Self(19);
    pub const X29: Self = Self(29);
    pub const X30: Self = Self(30);

    pub const fn new(index: u8) -> Option<Self> {
        if index < 31 {
            Some(Self(index))
        } else {
            None
        }
    }

    pub const fn index(self) -> u8 {
        self.0
    }

    pub const fn class(self) -> GprClass {
        let i = self.0;
        if i <= 7 {
            GprClass::ArgResult
        } else if i == 8 {
            GprClass::IndirectResult
        } else if i <= 15 {
            GprClass::Temporary
        } else if i <= 17 {
            GprClass::IntraProcedure
        } else if i == 18 {
            GprClass::Platform
        } else if i <= 28 {
            GprClass::CalleeSaved
        } else if i == 29 {
            GprClass::FramePointer
        } else {
            GprClass::Link
        }
    }

    /// What a host [`crate::GuestFn`] may do to this register. `runtime/host.h`.
    pub const fn host_duty(self) -> HostGprDuty {
        let i = self.0;
        if i <= 18 {
            HostGprDuty::Clobber
        } else if i <= 29 {
            HostGprDuty::Preserve
        } else {
            HostGprDuty::Link
        }
    }
}

/// Integer argument registers x0-x7, in order.
pub(crate) const ARG_GPRS: [Gpr; 8] = [
    Gpr(0),
    Gpr(1),
    Gpr(2),
    Gpr(3),
    Gpr(4),
    Gpr(5),
    Gpr(6),
    Gpr(7),
];

/// `Cpu.v` index. v0-v31. Each register is 16 bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct VecReg(pub(crate) u8);

impl VecReg {
    pub const V0: Self = Self(0);
    pub const V7: Self = Self(7);
    pub const V8: Self = Self(8);
    pub const V15: Self = Self(15);
    pub const V16: Self = Self(16);
    pub const V31: Self = Self(31);

    pub const fn new(index: u8) -> Option<Self> {
        if index < 32 {
            Some(Self(index))
        } else {
            None
        }
    }

    pub const fn index(self) -> u8 {
        self.0
    }

    pub const fn class(self) -> VecClass {
        let i = self.0;
        if i <= 7 {
            VecClass::ArgResult
        } else if i <= 15 {
            VecClass::Preserved
        } else {
            VecClass::Temporary
        }
    }
}

/// AAPCS64 class of a general-purpose register.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GprClass {
    /// x0-x7. Integer and pointer arguments and results.
    ArgResult,
    /// x8. Address of an indirect result.
    IndirectResult,
    /// x9-x15. Caller-saved temporaries.
    Temporary,
    /// x16-x17. IP0 and IP1.
    IntraProcedure,
    /// x18. Platform register. The guest thread pointer is `Cpu.tpidr`.
    Platform,
    /// x19-x28. Callee-saved.
    CalleeSaved,
    /// x29. Frame pointer. Callee-saved.
    FramePointer,
    /// x30. Link register.
    Link,
}

/// What a host `GuestFn` may do to a general-purpose register. `runtime/host.h`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostGprDuty {
    /// x0-x18. The function may overwrite these.
    Clobber,
    /// x19-x29. The function must leave these as it found them.
    Preserve,
    /// x30. The generator writes the link before a call and reloads x30 afterwards.
    Link,
}

/// Vector register class for a host `GuestFn`.
///
/// The generator's post-call reload covers general-purpose registers and SP.
/// Vector values stay in `Cpu.v`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VecClass {
    /// v0-v7. A host function may clobber these.
    ArgResult,
    /// v8-v15. A host function must preserve the whole register.
    Preserved,
    /// v16-v31. A host function may clobber these.
    Temporary,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpr_rejects_x31_and_vec_rejects_v32() {
        assert!(Gpr::new(30).is_some());
        assert!(Gpr::new(31).is_none());
        assert!(VecReg::new(31).is_some());
        assert!(VecReg::new(32).is_none());
    }

    #[test]
    fn classes_match_aapcs64() {
        assert_eq!(Gpr::X0.class(), GprClass::ArgResult);
        assert_eq!(Gpr::X8.class(), GprClass::IndirectResult);
        assert_eq!(Gpr::new(9).unwrap().class(), GprClass::Temporary);
        assert_eq!(Gpr::new(16).unwrap().class(), GprClass::IntraProcedure);
        assert_eq!(Gpr::X18.class(), GprClass::Platform);
        assert_eq!(Gpr::X19.class(), GprClass::CalleeSaved);
        assert_eq!(Gpr::X29.class(), GprClass::FramePointer);
        assert_eq!(Gpr::X30.class(), GprClass::Link);
        assert_eq!(VecReg::V0.class(), VecClass::ArgResult);
        assert_eq!(VecReg::V8.class(), VecClass::Preserved);
        assert_eq!(VecReg::V16.class(), VecClass::Temporary);
    }

    #[test]
    fn host_function_duties() {
        assert_eq!(Gpr::X18.host_duty(), HostGprDuty::Clobber);
        assert_eq!(Gpr::X19.host_duty(), HostGprDuty::Preserve);
        assert_eq!(Gpr::X30.host_duty(), HostGprDuty::Link);
    }
}
