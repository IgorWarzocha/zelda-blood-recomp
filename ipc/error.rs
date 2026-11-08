/// Host-side failure. Guest result codes stay in [`crate::ResultCode`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Named, not ported. Not a guest result code.
    Unimplemented,
    InvalidServiceName,
    /// Process stop (`rt_fatal`). The text is the C reason.
    Fatal(&'static str),
}
