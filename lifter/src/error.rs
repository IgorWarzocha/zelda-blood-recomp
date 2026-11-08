//! Failures of decode, planning, and placement.

use std::fmt;

use layout::ModuleName;

/// The word is an encoding this lifter does not lower.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Unsupported {
    detail: String,
}

impl Unsupported {
    pub(crate) fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }

    pub fn detail(&self) -> &str {
        &self.detail
    }
}

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.detail)
    }
}

impl std::error::Error for Unsupported {}

/// The flag planner rejected a block.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FlagError {
    /// `effects` and `succ` have different lengths.
    Shape,
    /// A successor index is outside the block.
    Successor { insn: usize, next: usize },
    /// A call or exit index is outside the block.
    Index(usize),
    /// One instruction writes two flag definitions.
    Several,
    /// A rewrite left a `c->nzcv` or helper access in the text.
    Leftover,
    /// Flag text was not ASCII.
    Encoding,
}

impl fmt::Display for FlagError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FlagError::Shape => write!(f, "flag plan inputs differ in length"),
            FlagError::Successor { insn, next } => {
                write!(
                    f,
                    "instruction {insn} continues at {next}, outside the block"
                )
            }
            FlagError::Index(index) => write!(f, "flag plan index {index} is outside the block"),
            FlagError::Several => write!(f, "several flag definitions in one instruction"),
            FlagError::Leftover => write!(f, "flag access left after the rewrite"),
            FlagError::Encoding => write!(f, "flag text is not ASCII"),
        }
    }
}

impl std::error::Error for FlagError {}

/// The register planner rejected a block.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RegError {
    /// `texts` and `succ` disagree, or `clean` is the wrong length.
    Shape,
    /// A successor index is outside the block.
    Successor { insn: usize, next: usize },
    /// Instruction text was not ASCII.
    Encoding,
}

impl fmt::Display for RegError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegError::Shape => write!(f, "register plan inputs differ in length"),
            RegError::Successor { insn, next } => {
                write!(
                    f,
                    "instruction {insn} continues at {next}, outside the block"
                )
            }
            RegError::Encoding => write!(f, "register text is not ASCII"),
        }
    }
}

impl std::error::Error for RegError {}

/// Why [`crate::place_modules`] did not return bases.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaceError {
    /// Data-segment end plus bss overflowed, or the 4 KiB round did.
    Size(ModuleName),
    /// [`layout::place`] rejected the sizes.
    Layout(layout::LayoutError),
}

impl fmt::Display for PlaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlaceError::Size(name) => write!(f, "image size overflowed for {}", name.as_str()),
            PlaceError::Layout(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for PlaceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PlaceError::Layout(err) => Some(err),
            PlaceError::Size(_) => None,
        }
    }
}
