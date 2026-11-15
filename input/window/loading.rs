//! Loading-screen pixels use SDL's software renderer, never the guest queue.
use super::{log::sdl_error, slot};
use sdl3_sys::{pixels::SDL_PIXELFORMAT_RGBA32, render::*};
use std::cell::RefCell;

struct Canvas {
    renderer: *mut SDL_Renderer,
    texture: *mut SDL_Texture,
    size: (u32, u32),
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SDL_DestroyTexture(self.texture);
            SDL_DestroyRenderer(self.renderer);
        }
    }
}

thread_local! { static CANVAS: RefCell<Option<Canvas>> = const { RefCell::new(None) }; }

pub(super) fn paint(width: u32, height: u32, pixels: &[u8]) -> Result<(), String> {
    if !super::thread::LOADING.load(std::sync::atomic::Ordering::Acquire)
        || width == 0
        || height == 0
        || width > 8192
        || height > 8192
        || pixels.len() != width as usize * height as usize * 4
    {
        return Err("invalid loading screen frame".into());
    }
    CANVAS.with(|canvas| {
        let mut canvas = canvas.borrow_mut();
        if canvas.as_ref().is_some_and(|c| c.size != (width, height)) {
            *canvas = None;
        }
        if canvas.is_none() {
            let renderer =
                unsafe { SDL_CreateRenderer(slot::window_ptr() as *mut _, c"software".as_ptr()) };
            if renderer.is_null() {
                return Err(sdl_error());
            }
            let texture = unsafe {
                SDL_CreateTexture(
                    renderer,
                    SDL_PIXELFORMAT_RGBA32,
                    SDL_TEXTUREACCESS_STREAMING,
                    width as i32,
                    height as i32,
                )
            };
            if texture.is_null() {
                unsafe { SDL_DestroyRenderer(renderer) };
                return Err(sdl_error());
            }
            *canvas = Some(Canvas {
                renderer,
                texture,
                size: (width, height),
            });
        }
        let c = canvas.as_ref().unwrap();
        let success = unsafe {
            SDL_UpdateTexture(
                c.texture,
                std::ptr::null(),
                pixels.as_ptr().cast(),
                (width * 4) as i32,
            ) && SDL_RenderClear(c.renderer)
                && SDL_RenderTexture(c.renderer, c.texture, std::ptr::null(), std::ptr::null())
                && SDL_RenderPresent(c.renderer)
        };
        if success { Ok(()) } else { Err(sdl_error()) }
    })
}
