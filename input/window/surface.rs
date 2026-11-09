//! Vulkan loader queries. Instance and device handles stay opaque `u64`s:
//! sdl3-sys keeps its Vk wrappers private unless the ash feature is on.

use std::ffi::{CStr, c_char, c_void};

use sdl3_sys::video::SDL_Window;
use sdl3_sys::vulkan::SDL_Vulkan_GetInstanceExtensions;

use super::log::sdl_error;
use super::slot;
use super::types::GraphicsPtr;

unsafe extern "C" {
    #[link_name = "SDL_Vulkan_CreateSurface"]
    fn create_surface(
        window: *mut c_void,
        instance: u64,
        allocator: *const c_void,
        surface: *mut u64,
    ) -> bool;
    #[link_name = "SDL_Vulkan_GetPresentationSupport"]
    fn present_support(instance: u64, device: u64, queue_family: u32) -> bool;
}

pub fn extensions() -> &'static [&'static str] {
    static CACHED: std::sync::OnceLock<&'static [&'static str]> = std::sync::OnceLock::new();
    CACHED.get_or_init(|| {
        let mut count = 0;
        // Safety: video is up. SDL returns a stable list of extension name pointers.
        let list = unsafe { SDL_Vulkan_GetInstanceExtensions(&mut count) };
        if list.is_null() {
            eprintln!(
                "gfx: SDL_Vulkan_GetInstanceExtensions failed ({})",
                sdl_error()
            );
            return &[];
        }
        let names = unsafe { std::slice::from_raw_parts(list, count as usize) };
        let owned: Vec<&'static str> = names.iter().filter_map(|ptr| c_str(*ptr)).collect();
        Box::leak(owned.into_boxed_slice())
    })
}

pub fn can_present(instance: GraphicsPtr, device: GraphicsPtr, queue_family: u32) -> bool {
    if instance.is_null() || device.is_null() || slot::window_ptr() == 0 {
        return false;
    }
    // Safety: the integers are Vulkan dispatchable handles from the presenter.
    unsafe { present_support(instance.0 as u64, device.0 as u64, queue_family) }
}

pub fn create(instance: GraphicsPtr) -> GraphicsPtr {
    let window = slot::window_ptr() as *mut SDL_Window;
    if window.is_null() || instance.is_null() {
        return GraphicsPtr::NULL;
    }
    let mut surface = 0u64;
    // Safety: called on the video thread. `instance` is a Vulkan instance handle.
    let ok = unsafe {
        create_surface(
            window as *mut c_void,
            instance.0 as u64,
            std::ptr::null(),
            &mut surface,
        )
    };
    if !ok {
        eprintln!("gfx: SDL_Vulkan_CreateSurface failed ({})", sdl_error());
        return GraphicsPtr::NULL;
    }
    GraphicsPtr(surface as usize)
}

fn c_str(ptr: *const c_char) -> Option<&'static str> {
    if ptr.is_null() {
        return None;
    }
    // Safety: SDL owns the extension name for the process lifetime. The copy is leaked once.
    let owned = unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned();
    Some(Box::leak(owned.into_boxed_str()))
}
