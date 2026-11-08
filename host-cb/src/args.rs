//! Integer arguments for one `rt_call`.

use crate::error::Error;

/// `rt_call` takes at most eight arguments, each a `u64` in `x0`..`x7`.
pub const MAX_CALL_ARGS: usize = 8;

const _: () = {
    assert!(MAX_CALL_ARGS == 8);
};

/// Arguments for one host-to-guest call. Length is at most [`MAX_CALL_ARGS`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CallArgs {
    values: [u64; MAX_CALL_ARGS],
    len: u8,
}

impl CallArgs {
    pub fn new(args: &[u64]) -> Result<Self, Error> {
        if args.len() > MAX_CALL_ARGS {
            return Err(Error::BadArgumentCount);
        }
        let mut values = [0; MAX_CALL_ARGS];
        values[..args.len()].copy_from_slice(args);
        Ok(Self {
            values,
            len: args.len() as u8,
        })
    }

    pub const fn len(self) -> usize {
        self.len as usize
    }

    pub const fn is_empty(self) -> bool {
        self.len == 0
    }

    pub fn as_slice(&self) -> &[u64] {
        &self.values[..self.len as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nine_call_arguments_are_rejected() {
        assert_eq!(CallArgs::new(&[0; 9]), Err(Error::BadArgumentCount));
        let args = CallArgs::new(&[7, 8]).unwrap();
        assert_eq!(args.len(), 2);
        assert_eq!(args.as_slice(), &[7, 8]);
    }
}
