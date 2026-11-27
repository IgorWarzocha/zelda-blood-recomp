//! The maintained bridge owns PE loading, Windows TLS and calling conventions.
use super::{abi::*, sdk_error};
use crate::Error;
use std::{
    ffi::{CStr, CString},
    io::Write,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::OnceLock,
};

const FSR412: u64 = 0xf5a5ca1e01001002;

// The bridge retains DLL code and callbacks at process scope. The context
// lease excludes concurrent calls and fixes the bridge and DLL directory.
static LIBRARY: OnceLock<(PathBuf, Bridge)> = OnceLock::new();

pub(super) fn load(directory: &Path) -> Result<&'static Bridge, Error> {
    let directory = directory.canonicalize().map_err(sdk_error)?;
    let first = LIBRARY.get().is_none();
    if first {
        let library = directory.join("libffx_vk_linux.so");
        let bridge = unsafe { Bridge::new(&library) }
            .map_err(|e| sdk_error(format!("{}: {e}", library.display())))?;
        let _ = LIBRARY.set((directory.clone(), bridge));
    }
    let (loaded, bridge) = LIBRARY.get().unwrap();
    if *loaded != directory {
        return Err(sdk_error(
            "bridge and DLL directory are fixed for this process",
        ));
    }
    let path = CString::new(directory.as_os_str().as_bytes()).map_err(sdk_error)?;
    let check = |action, result| {
        if result == 0 {
            Ok(())
        } else {
            let why = text(unsafe { (bridge.ffxvkError)() });
            Err(sdk_error(format!("{action}: {why} (code {result})")))
        }
    };
    check("load AMD Vulkan DLLs", unsafe {
        (bridge.ffxvkLoad)(path.as_ptr())
    })?;
    check("select full hardware model", unsafe {
        (bridge.ffxvkFsr4Model)(null())
    })?;
    if first {
        eprintln!("FSR Linux bridge loaded from {}", directory.display());
    }
    Ok(bridge)
}

fn text(ptr: *const std::ffi::c_char) -> String {
    if ptr.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
}

unsafe extern "C" fn message(kind: u32, wide: *const u32) {
    let mut text = String::new();
    if !wide.is_null() {
        let mut p = wide;
        while unsafe { *p } != 0 {
            text.push(char::from_u32(unsafe { *p }).unwrap_or(char::REPLACEMENT_CHARACTER));
            p = unsafe { p.add(1) };
        }
    }
    let _ = writeln!(std::io::stderr(), "FSR SDK message {kind}: {text}");
}

pub(super) fn status(action: &str, code: u32) -> Result<(), Error> {
    if code == FFX_API_RETURN_OK {
        Ok(())
    } else {
        Err(sdk_error(format!("{action}: FFX result {code}")))
    }
}

pub(super) fn header(kind: u64) -> ffxApiHeader {
    ffxApiHeader {
        type_: kind,
        pNext: null_mut(),
    }
}

pub(super) fn dimensions([width, height]: [u32; 2]) -> FfxApiDimensions2D {
    FfxApiDimensions2D { width, height }
}

pub(super) fn create(
    bridge: &Bridge,
    mut device: VkDeviceContext,
    render: [u32; 2],
    output: [u32; 2],
    context: &mut ffxContext,
) -> Result<(), Error> {
    let mut count = 0;
    let mut versions = ffxQueryDescGetVersions {
        header: header(FFX_API_QUERY_DESC_TYPE_GET_VERSIONS.into()),
        createDescType: UPSCALE,
        device: (&raw mut device).cast(),
        outputCount: &raw mut count,
        ..Default::default()
    };
    let query = |versions: &mut ffxQueryDescGetVersions| unsafe {
        (bridge.ffxQuery)(null_mut(), std::ptr::from_mut(versions).cast())
    };
    status("query provider count", query(&mut versions))?;
    let mut ids = [0; 256];
    if count == 0 || count > ids.len() as u64 {
        return Err(sdk_error("invalid provider count"));
    }
    let capacity = count;
    versions.versionIds = ids.as_mut_ptr();
    status("enumerate providers", query(&mut versions))?;
    if count > capacity || !ids[..count as usize].contains(&FSR412) {
        return Err(sdk_error("FSR 4.1.2 unavailable or provider list changed"));
    }
    let mut version = ffxCreateContextDescUpscaleVersion {
        header: header(UPSCALE_VERSION),
        version: VERSION as u32,
    };
    let mut pin = ffxOverrideVersion {
        header: ffxApiHeader {
            pNext: (&raw mut version).cast(),
            ..header(FFX_API_DESC_TYPE_OVERRIDE_VERSION.into())
        },
        versionId: FSR412,
    };
    let mut backend = ffxCreateBackendVKDesc {
        header: ffxApiHeader {
            pNext: (&raw mut pin).cast(),
            ..header(BACKEND)
        },
        deviceContext: device,
    };
    let mut desc = ffxCreateContextDescUpscale {
        header: ffxApiHeader {
            pNext: (&raw mut backend).cast(),
            ..header(UPSCALE)
        },
        flags: FFX_UPSCALE_ENABLE_HIGH_DYNAMIC_RANGE | FFX_UPSCALE_ENABLE_AUTO_EXPOSURE,
        maxRenderSize: dimensions(render),
        maxUpscaleSize: dimensions(output),
        fpMessage: Some(message),
    };
    status("create context", unsafe {
        (bridge.ffxCreateContext)(context, (&raw mut desc).cast(), null())
    })
}

pub(super) fn qualify(bridge: &Bridge, context: &mut ffxContext) -> Result<(), Error> {
    let mut provider = ffxQueryGetProviderVersion {
        header: header(FFX_API_QUERY_DESC_TYPE_GET_PROVIDER_VERSION.into()),
        ..Default::default()
    };
    status("query selected provider", unsafe {
        (bridge.ffxQuery)(context, (&raw mut provider).cast())
    })?;
    if provider.versionId != FSR412 {
        return Err(sdk_error("selected provider is not FSR 4.1.2"));
    }
    let name = text(provider.versionName);
    let mut requirements = ffxQueryDescUpscaleGetResourceRequirements {
        header: header(RESOURCES),
        ..Default::default()
    };
    status("query resource requirements", unsafe {
        (bridge.ffxQuery)(context, (&raw mut requirements).cast())
    })?;
    let supplied = FFX_API_QUERY_RESOURCE_INPUT_COLOR
        | FFX_API_QUERY_RESOURCE_INPUT_DEPTH
        | FFX_API_QUERY_RESOURCE_INPUT_MV
        | FFX_API_QUERY_RESOURCE_INPUT_EXPOSURE;
    if requirements.required_resources & !u64::from(supplied) != 0 {
        return Err(sdk_error("SDK requires unavailable scene inputs"));
    }
    eprintln!(
        "FSR SDK selected provider {:#018x} {name} (model not attested)",
        provider.versionId
    );
    Ok(())
}
