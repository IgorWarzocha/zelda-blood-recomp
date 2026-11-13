//! VK_KHR_device_fault revision 1 (extension 574), owned registry ABI.
//! Masked driver recovery does not necessarily return VK_ERROR_DEVICE_LOST;
//! written resources are undefined and cannot establish guest completion.
mod amdgpu;
use crate::Error;
use ash::vk;
use std::{
    ffi::{c_char, c_void},
    sync::Mutex,
};

pub(super) const NAME: &std::ffi::CStr = c"VK_KHR_device_fault";

#[repr(C)]
pub(super) struct Features {
    s_type: vk::StructureType,
    pub p_next: *mut c_void,
    pub device_fault: vk::Bool32,
    pub vendor_binary: vk::Bool32,
    pub report_masked: vk::Bool32,
    pub lost_on_masked: vk::Bool32,
}
impl Default for Features {
    fn default() -> Self {
        Self {
            s_type: vk::StructureType::from_raw(1_000_573_000),
            p_next: std::ptr::null_mut(),
            device_fault: 0,
            vendor_binary: 0,
            report_masked: 0,
            lost_on_masked: 0,
        }
    }
}
unsafe impl vk::TaggedStructure for Features {
    const STRUCTURE_TYPE: vk::StructureType = vk::StructureType::from_raw(1_000_573_000);
}
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for Features {}
unsafe impl vk::ExtendsDeviceCreateInfo for Features {}

pub(super) fn query(
    loaded: &super::instance::Loaded,
    physical: vk::PhysicalDevice,
    available: bool,
) -> (Features, bool, bool, bool) {
    let mut features = Features::default();
    if available {
        unsafe {
            loaded.instance().get_physical_device_features2(
                physical,
                &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut features),
            );
        }
    }
    let reporting = features.device_fault != 0;
    let masked = reporting && features.report_masked != 0;
    let lost = reporting && features.lost_on_masked != 0;
    features.vendor_binary = 0;
    features.p_next = std::ptr::null_mut();
    (features, reporting, masked, lost)
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Address {
    kind: i32,
    address: u64,
    precision: u64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Vendor {
    description: [c_char; 256],
    code: u64,
    data: u64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Report {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    flags: u32,
    group: u64,
    description: [c_char; 256],
    fault_address: Address,
    instruction_address: Address,
    vendor: Vendor,
}
impl Default for Report {
    fn default() -> Self {
        Self {
            s_type: vk::StructureType::from_raw(1_000_573_002),
            p_next: std::ptr::null_mut(),
            flags: 0,
            group: 0,
            description: [0; 256],
            fault_address: Address::default(),
            instruction_address: Address::default(),
            vendor: Vendor {
                description: [0; 256],
                code: 0,
                data: 0,
            },
        }
    }
}

type GetReports = unsafe extern "system" fn(vk::Device, u64, *mut u32, *mut Report) -> vk::Result;

pub(super) struct Monitor {
    get_reports: Option<GetReports>,
    reset: Option<amdgpu::Observer>,
    // Reports are consumed exactly once. Keep the first cause sticky under
    // the same lock so another completion thread cannot miss a consumed reset.
    fault: Mutex<Option<Error>>,
}
impl Monitor {
    pub(super) fn load(
        instance: &ash::Instance,
        device: &ash::Device,
        physical: vk::PhysicalDevice,
        drm_supported: bool,
        khr: Option<(bool, bool)>,
    ) -> Result<Option<Self>, Error> {
        let get_reports = if let Some((masked, lost_on_masked)) = khr {
            let function = unsafe {
                instance
                    .get_device_proc_addr(device.handle(), c"vkGetDeviceFaultReportsKHR".as_ptr())
            }
            .ok_or(Error::Unsupported)?;
            eprintln!(
                "vk: KHR device fault monitoring enabled masked_reports={masked} device_lost_on_masked={lost_on_masked}; watchdog coverage additionally requires native reset observation"
            );
            Some(unsafe {
                std::mem::transmute::<unsafe extern "system" fn(), GetReports>(function)
            })
        } else {
            None
        };
        let reset = if drm_supported {
            match amdgpu::Observer::open(instance, physical) {
                Ok(observer) => Some(observer),
                Err(error) => {
                    eprintln!(
                        "vk: AMDGPU reset observer unavailable: {error}; KHR-only fault reports may not cover driver-masked watchdog recovery"
                    );
                    None
                }
            }
        } else {
            eprintln!(
                "vk: selected Vulkan device lacks DRM identity; KHR-only fault reports may not cover driver-masked watchdog recovery"
            );
            None
        };
        if get_reports.is_none() && reset.is_none() {
            return Ok(None);
        }
        let monitor = Self {
            get_reports,
            reset,
            fault: Mutex::new(None),
        };
        monitor.check(device)?;
        Ok(Some(monitor))
    }

    pub(super) fn check(&self, device: &ash::Device) -> Result<(), Error> {
        let mut fault = self.fault.lock().map_err(|_| Error::Device)?;
        if let Some(error) = *fault {
            return Err(error);
        }
        if let Some(reset) = &self.reset {
            match reset.flags() {
                Ok(flags) if flags & amdgpu::INVALID_WRITES != 0 => {
                    let error = Error::DeviceReset { flags };
                    *fault = Some(error);
                    super::buffer::address_ledger::persist_fault(device, None);
                    eprintln!(
                        "vk: AMDGPU GLOBAL RESET/VRAM LOSS flags={flags:#x}; driver may retire timeline fences without valid writes, refusing completion/publication/retirement. Observer submits no GPU jobs; this does not identify the guilty workload"
                    );
                    return Err(error);
                }
                Ok(_) => {}
                Err(error) => {
                    *fault = Some(Error::Device);
                    eprintln!(
                        "vk: AMDGPU reset status query failed: {error}; refusing completion/publication"
                    );
                    return Err(Error::Device);
                }
            }
        }
        let Some(get_reports) = self.get_reports else {
            return Ok(());
        };
        let mut reports = [Report::default(); 4];
        let mut count = reports.len() as u32;
        let result = unsafe { get_reports(device.handle(), 0, &mut count, reports.as_mut_ptr()) };
        if result == vk::Result::TIMEOUT {
            return Ok(());
        }
        if result != vk::Result::SUCCESS && result != vk::Result::INCOMPLETE {
            eprintln!(
                "vk: device fault report query failed: {result:?}; refusing completion/publication"
            );
            *fault = Some(Error::Device);
            return Err(Error::Device);
        }
        if count == 0 {
            if result == vk::Result::SUCCESS {
                return Ok(());
            }
            eprintln!(
                "vk: incomplete device fault report without entries; refusing completion/publication"
            );
            *fault = Some(Error::Device);
            return Err(Error::Device);
        }
        let error = Error::DeviceFault {
            flags: reports[0].flags,
        };
        *fault = Some(error);
        super::buffer::address_ledger::persist_fault(
            device,
            reports
                .iter()
                .take((count as usize).min(reports.len()))
                .find(|report| report.flags & 2 != 0)
                .map(|report| report.fault_address.address),
        );
        for report in reports.iter().take((count as usize).min(reports.len())) {
            eprintln!(
                "vk: DEVICE FAULT masked={} device_lost={} watchdog_timeout={} flags={:#x} group={} description={}; GPU writes may be undefined, no completion/guest outputs will be published",
                report.flags & 1 == 0,
                report.flags & 1 != 0,
                report.flags & 16 != 0,
                report.flags,
                report.group,
                description(&report.description)
            );
            if report.flags & 2 != 0 {
                eprintln!("vk: device fault address={:#x?}", report.fault_address);
            }
            if report.flags & 4 != 0 {
                eprintln!(
                    "vk: device fault instruction={:#x?}",
                    report.instruction_address
                );
            }
            if report.flags & 8 != 0 {
                eprintln!(
                    "vk: device fault vendor description={} code={:#x} data={:#x}",
                    description(&report.vendor.description),
                    report.vendor.code,
                    report.vendor.data
                );
            }
        }
        if result == vk::Result::INCOMPLETE {
            eprintln!(
                "vk: additional device fault reports omitted after first fatal report (capture limit=4)"
            );
        }
        Err(error)
    }
}

fn description(chars: &[c_char; 256]) -> String {
    let end = chars.iter().position(|&ch| ch == 0).unwrap_or(chars.len());
    String::from_utf8_lossy(&chars[..end].iter().map(|&ch| ch as u8).collect::<Vec<_>>())
        .into_owned()
}
