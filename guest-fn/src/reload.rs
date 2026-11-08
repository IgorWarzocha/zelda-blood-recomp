//! What the generator reloads from `Cpu` after an ordinary call.
//!
//! `recomp/regs.py` and `recomp/flags.py`. Trusted mode reloads x0-x18 and x30.
//! The callee preserves x19-x29 and SP. NZCV is not an argument or a result.

use crate::Gpr;

/// Whether the generator reloads a register from `Cpu` after an ordinary call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AfterCall {
    /// Read the local back from `Cpu`.
    Reload,
    /// The local still matches `Cpu`.
    Keep,
}

/// `gen.py` trusts AAPCS64 callee-saved registers unless `--no-callee-saved-trust` is set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CalleeSavedTrust {
    /// Default. The callee preserves x19-x29 and SP.
    Trusted,
    /// Reload x19-x29 and SP as well.
    Untrusted,
}

/// NZCV is not passed into a call and is not returned.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FlagsAcrossCall {
    Discarded,
}

pub const NZCV_ACROSS_CALL: FlagsAcrossCall = FlagsAcrossCall::Discarded;

impl Gpr {
    /// Reload set for an ordinary call. Trusted mode reloads x0-x18 and x30.
    pub const fn after_call(self, trust: CalleeSavedTrust) -> AfterCall {
        match trust {
            CalleeSavedTrust::Untrusted => AfterCall::Reload,
            CalleeSavedTrust::Trusted => {
                let i = self.0;
                if i <= 18 || i == 30 {
                    AfterCall::Reload
                } else {
                    AfterCall::Keep
                }
            }
        }
    }
}

/// SP after an ordinary call. Trusted mode keeps it.
pub const fn sp_after_call(trust: CalleeSavedTrust) -> AfterCall {
    match trust {
        CalleeSavedTrust::Trusted => AfterCall::Keep,
        CalleeSavedTrust::Untrusted => AfterCall::Reload,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trusted_reload_is_x0_through_x18_and_x30() {
        let trust = CalleeSavedTrust::Trusted;
        assert_eq!(Gpr::X0.after_call(trust), AfterCall::Reload);
        assert_eq!(Gpr::X18.after_call(trust), AfterCall::Reload);
        assert_eq!(Gpr::X19.after_call(trust), AfterCall::Keep);
        assert_eq!(Gpr::X29.after_call(trust), AfterCall::Keep);
        assert_eq!(Gpr::X30.after_call(trust), AfterCall::Reload);
        assert_eq!(sp_after_call(trust), AfterCall::Keep);
        assert_eq!(
            Gpr::X19.after_call(CalleeSavedTrust::Untrusted),
            AfterCall::Reload
        );
        assert_eq!(
            sp_after_call(CalleeSavedTrust::Untrusted),
            AfterCall::Reload
        );
        assert_eq!(NZCV_ACROSS_CALL, FlagsAcrossCall::Discarded);
    }
}
