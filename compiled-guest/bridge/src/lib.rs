//! Guest execution bridge for x86-64 Linux. Rust plans and completes each
//! transition; only the assembly gateway can abandon or migrate a guest stack.
#![cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#![allow(unsafe_op_in_unsafe_fn)]

mod abi;
mod checkpoint;
mod dispatch;
mod fiber;
mod fp;
mod frame;
mod gateway;
mod jump;
mod patches;
#[cfg(feature = "fp-lane-census")]
mod probe;
mod services;
