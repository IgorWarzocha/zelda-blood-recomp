//! Retained device identity. Native recordings consume mode values; replacing
//! a device at the same guest address cannot revive its old identity.
use super::{BootFault, Call, fault};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

const UPPER_LEFT: u8 = 1;
const NEAR_ZERO: u8 = 2;
const FINALIZED: u8 = 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DeviceModes {
    pub upper_left: bool,
    pub negative_one_to_one: bool,
}

#[derive(Clone)]
pub(crate) struct DeviceRef(Arc<Identity>);

struct Identity {
    address: u64,
    flags: u32,
    mode: AtomicU8,
}

impl DeviceRef {
    pub(in crate::graphics) fn same_owner(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn modes(&self) -> Result<DeviceModes, BootFault> {
        let state = self.0.mode.load(Ordering::Acquire);
        if state & FINALIZED != 0 {
            return Err(fault(format_args!(
                "finalized NVN device {:#x}",
                self.0.address
            )));
        }
        Ok(DeviceModes {
            upper_left: state & UPPER_LEFT != 0,
            negative_one_to_one: state & NEAR_ZERO == 0,
        })
    }

    pub(crate) fn same_device(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub(super) fn flags(&self) -> u32 {
        self.0.flags
    }

    // Every mutator is serialized by the native device owner. Only readers
    // of immutable packets may inspect the atomically published mode outside it.
    pub(super) fn set_origin(&self, upper_left: bool) {
        self.set(UPPER_LEFT, upper_left);
    }

    pub(super) fn set_depth(&self, near_zero: bool) {
        self.set(NEAR_ZERO, near_zero);
    }

    fn set(&self, bit: u8, enabled: bool) {
        let old = self.0.mode.load(Ordering::Relaxed);
        let new = if enabled { old | bit } else { old & !bit };
        if old != new {
            self.0.mode.store(new, Ordering::Release);
        }
    }
}

pub(super) type SharedDevices =
    Arc<std::sync::RwLock<platform::fast_hash::FastHashMap<u64, DeviceRef>>>;

pub(in crate::graphics) fn lookup_shared(
    live: &SharedDevices,
    address: u64,
) -> Result<DeviceRef, BootFault> {
    live.read()
        .unwrap()
        .get(&address)
        .cloned()
        .ok_or_else(|| fault(format_args!("uninitialized NVN device at {address:#x}")))
}

#[derive(Default)]
pub(crate) struct Devices {
    live: SharedDevices,
}

impl Devices {
    pub(super) fn shared(&self) -> SharedDevices {
        self.live.clone()
    }

    pub(crate) fn reference(&self, address: u64) -> Result<DeviceRef, BootFault> {
        lookup_shared(&self.live, address)
    }

    fn get(&self, address: u64) -> Result<DeviceRef, BootFault> {
        lookup_shared(&self.live, address)
    }

    fn create(
        &mut self,
        address: u64,
        flags: u32,
        write_object: impl FnOnce() -> Result<(), BootFault>,
    ) -> Result<(), BootFault> {
        if self.live.read().unwrap().contains_key(&address) {
            return Err(fault(format_args!(
                "NVN device already initialized at {address:#x}"
            )));
        }
        write_object()?;
        self.live.write().unwrap().insert(
            address,
            DeviceRef(Arc::new(Identity {
                address,
                flags,
                mode: AtomicU8::new(0),
            })),
        );
        Ok(())
    }

    fn remove(
        &mut self,
        address: u64,
        clear_object: impl FnOnce() -> Result<(), BootFault>,
    ) -> Result<(), BootFault> {
        if !self.live.read().unwrap().contains_key(&address) {
            return Err(fault(format_args!(
                "uninitialized NVN device at {address:#x}"
            )));
        }
        clear_object()?;
        if let Some(removed) = self.live.write().unwrap().remove(&address) {
            removed.0.mode.store(FINALIZED, Ordering::Release);
        }
        Ok(())
    }

    pub(super) fn invoke(&mut self, name: &str, call: &mut Call<'_>) -> Result<bool, BootFault> {
        let [address, arg, arg2, arg3] = call.cpu.x[..4].try_into().unwrap();
        let return_value = match name {
            "nvnDeviceInitialize" => {
                let flags = call.read_array::<4>(arg)?;
                self.create(address, u32::from_le_bytes(flags), || {
                    let mut bytes = [0u8; 32];
                    bytes[..4].copy_from_slice(b"DEV\0");
                    bytes[4..8].copy_from_slice(&flags);
                    call.write(address, &bytes)
                })?;
                Some(1)
            }
            "nvnDeviceFinalize" => {
                self.remove(address, || call.write(address, &0u32.to_le_bytes()))?;
                None
            }
            "nvnDeviceGetFlags" => Some(u64::from(self.get(address)?.flags())),
            "nvnDeviceGetWindowOriginMode" => {
                Some(u64::from(self.get(address)?.modes()?.upper_left))
            }
            "nvnDeviceGetDepthMode" => {
                Some(u64::from(!self.get(address)?.modes()?.negative_one_to_one))
            }
            "nvnDeviceSetWindowOriginMode" | "nvnDeviceSetDepthMode" => {
                let identity = self.get(address)?;
                let value = arg as u32;
                if value > 1 {
                    return Err(fault("invalid NVN device mode"));
                }
                let depth = name == "nvnDeviceSetDepthMode";
                call.write(
                    at(address, if depth { 12 } else { 8 })?,
                    &value.to_le_bytes(),
                )?;
                if depth {
                    identity.set_depth(value != 0);
                } else {
                    identity.set_origin(value != 0);
                }
                None
            }
            "nvnDeviceInstallDebugCallback" => {
                self.get(address)?;
                let mut callback = [0u8; 16];
                let function = if arg3 as u8 != 0 { arg } else { 0 };
                callback[..8].copy_from_slice(&function.to_le_bytes());
                callback[8..].copy_from_slice(&arg2.to_le_bytes());
                call.write(at(address, 16)?, &callback)?;
                None
            }
            _ => return Ok(false),
        };
        if let Some(result) = return_value {
            call.cpu.x[0] = result;
        }
        Ok(true)
    }
}

fn at(address: u64, offset: u64) -> Result<u64, BootFault> {
    address
        .checked_add(offset)
        .ok_or_else(|| fault("NVN device address overflow"))
}
