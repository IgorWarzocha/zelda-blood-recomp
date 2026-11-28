//! Guest execution bridge for x86-64 Linux. Rust plans and completes each
//! transition; only the assembly gateway can abandon or migrate a guest stack.
#![cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#![allow(unsafe_op_in_unsafe_fn)]

mod abi;
mod checkpoint;
mod cpu_op;
mod dispatch;
mod fiber;
mod fp;
mod frame;
mod gateway;
#[allow(dead_code)]
#[path = "../../src/image_abi.rs"]
mod image_abi;
mod jump;
#[cfg(feature = "original-call-observer")]
mod observation;
#[cfg(feature = "original-call-observer")]
#[path = "../../src/observation_abi.rs"]
#[allow(dead_code)]
mod observation_abi;
mod patches;
#[cfg(feature = "fp-lane-census")]
mod probe;
#[allow(dead_code)]
#[path = "../../src/recorder_service.rs"]
mod recorder_service;
mod services;
