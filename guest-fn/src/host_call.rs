//! Argument block for a host-to-guest call.
//!
//! At most eight `u64` values. `rt_call` in `runtime/host.h` does not pass
//! arguments on the stack.

use std::fmt;

use crate::RT_CALL_MAX_ARGS;

/// Host-to-guest arguments for [`crate::rt_call`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostCall {
    target: u64,
    args: [u64; RT_CALL_MAX_ARGS as usize],
    arg_count: u8,
}

/// [`HostCall::new`] rejected the argument list.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CallError {
    /// More than [`RT_CALL_MAX_ARGS`] integer arguments.
    ArgCount { count: usize, max: u8 },
}

impl HostCall {
    /// `target` is the guest address to dispatch. `args` are written to x0 onward.
    pub fn new(target: u64, args: &[u64]) -> Result<Self, CallError> {
        if args.len() > RT_CALL_MAX_ARGS as usize {
            return Err(CallError::ArgCount {
                count: args.len(),
                max: RT_CALL_MAX_ARGS,
            });
        }
        let mut stored = [0; RT_CALL_MAX_ARGS as usize];
        stored[..args.len()].copy_from_slice(args);
        Ok(Self {
            target,
            args: stored,
            arg_count: args.len() as u8,
        })
    }

    pub const fn target(self) -> u64 {
        self.target
    }

    pub fn args(&self) -> &[u64] {
        &self.args[..self.arg_count as usize]
    }
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CallError::ArgCount { count, max } => {
                write!(f, "rt_call takes at most {max} arguments, got {count}")
            }
        }
    }
}

impl std::error::Error for CallError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RT_RET_HOST;

    #[test]
    fn stores_at_most_eight_arguments() {
        assert_eq!(
            HostCall::new(1, &[0; 9]),
            Err(CallError::ArgCount { count: 9, max: 8 })
        );
        let call = HostCall::new(RT_RET_HOST, &[3, 4]).unwrap();
        assert_eq!(call.target(), RT_RET_HOST);
        assert_eq!(call.args(), &[3, 4]);
    }
}
