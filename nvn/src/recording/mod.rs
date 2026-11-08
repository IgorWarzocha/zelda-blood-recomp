//! Recording copies.
//!
//! [`table`] stores finished handles. [`lifetime`] retires a copy when its
//! control-memory byte is added again, unless a submit is still waiting on
//! replay. [`prepare`] chooses the bytes a submit replays. [`resolve`] reads
//! deferred operands after producer fences are visible.

mod io;
mod lifetime;
mod prepare;
mod resolve;
mod table;

pub use io::SubmitIo;
pub use table::Recordings;

#[cfg(test)]
mod tests {
    mod hold;
    mod lifetime;
    mod submit;
    mod support;
    mod wait;
}
