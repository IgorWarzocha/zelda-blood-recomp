//! Device-loss breadcrumb codes from `runtime/vk_crumbs.c`.
//!
//! A marker word stores the kind in the top 4 bits and the number in the low 28.
//! After a device loss, word 0 is the newest point the GPU reached and word 1 is
//! the newest point it had finished. The host-coherent buffer stays with the device
//! owner. This module records those two words. It does not submit marker commands.

mod buffer;
mod code;

pub use buffer::{Breadcrumbs, CrumbPair, CrumbPhase};
pub use code::{CrumbCode, CrumbKind};
