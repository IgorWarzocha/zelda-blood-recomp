use std::fmt;

/// Why a guest program was not emitted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// NVN2 control header is not a native Ampere program.
    Control,
    /// Code length, header, or EXIT does not describe a captured body.
    Code,
    /// The shader header is not a vertex stage.
    NotVertex,
    /// Sampler wrap metadata must describe every descriptor element.
    Sampler { binding: u32 },
    /// Typed descriptor bindings must own unique, nonempty directory intervals.
    ImageBinding { binding: u32 },
    /// Dynamic TEX offsets require the consuming device's maintenance8 feature.
    DynamicTextureOffset { index: usize },
    /// Opcode `opcode` at captured instruction `index` is outside this slice.
    Opcode { index: usize, opcode: u32 },
    /// A supported opcode uses a mode this translator does not emit.
    Mode { index: usize, opcode: u32 },
    /// A read of `register` at instruction `index` has no prior write.
    Register { index: usize, register: u8 },
    /// Attribute byte `address` is not a vertex input or output of this slice.
    Attribute { index: usize, address: u16 },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Control => write!(f, "native Ampere control header"),
            Self::Code => write!(f, "vertex code span or missing unconditional EXIT"),
            Self::NotVertex => write!(f, "shader header is not a vertex stage"),
            Self::Sampler { binding } => {
                write!(f, "invalid sampler wrap metadata for binding {binding}")
            }
            Self::ImageBinding { binding } => {
                write!(
                    f,
                    "invalid typed descriptor directory layout at binding {binding}"
                )
            }
            Self::DynamicTextureOffset { index } => write!(
                f,
                "dynamic texture offset at instruction {index} requires enabled Vulkan maintenance8"
            ),
            Self::Opcode { index, opcode } => {
                write!(f, "unsupported opcode {opcode:#05x} at instruction {index}")
            }
            Self::Mode { index, opcode } => {
                write!(f, "unsupported mode {opcode:#05x} at instruction {index}")
            }
            Self::Register { index, register } => {
                write!(f, "unwritten R{register} at instruction {index}")
            }
            Self::Attribute { index, address } => {
                write!(f, "attribute {address:#x} at instruction {index}")
            }
        }
    }
}

impl std::error::Error for Error {}
