//! The game window. Video calls that must run on the window thread are posted there.

use std::sync::atomic::Ordering;

use super::close;
use super::frame;
use super::hooks::{self, Presenter};
use super::probe;
use super::slot;
use super::surface;
use super::thread::{self, VIDEO_OK};
use super::types::{ClientSize, Focus, GraphicsPtr, PixelDensity, ProbeClick, WindowEvent};
use sdl3_sys::video::SDL_Window;

/// The game window. Not a swapchain.
pub struct GameWindow;

impl GameWindow {
    /// The window [`Self::open`] started. Does not start video or present a frame.
    pub fn attached() -> Self {
        Self
    }

    pub fn open() -> Self {
        thread::ensure();
        if VIDEO_OK.load(Ordering::Acquire) && slot::window_ptr() == 0 {
            slot::call(false, thread::open_window);
        }
        Self
    }

    /// Native loading screen before any guest or Vulkan device exists.
    pub fn open_loading() -> Result<Self, String> {
        if slot::thread_running() {
            return Err("loading screen must open before the game window".into());
        }
        thread::LOADING.store(true, Ordering::Release);
        let window = Self::open();
        if !VIDEO_OK.load(Ordering::Acquire) || slot::window_ptr() == 0 {
            return Err("cannot open preparation window".into());
        }
        Ok(window)
    }

    pub fn paint_loading(&self, width: u32, height: u32, rgba: Vec<u8>) -> Result<(), String> {
        slot::call(Err("window thread unavailable".into()), move || {
            super::loading::paint(width, height, &rgba)
        })
    }

    pub fn reset_close_request(&self) {
        close::reset();
    }

    pub fn density(&self) -> PixelDensity {
        PixelDensity(frame::density())
    }

    pub fn dpi(&self) -> u32 {
        frame::dpi(raw())
    }

    pub fn client_size(&self) -> ClientSize {
        let (width, height) = frame::client_size(raw());
        ClientSize { width, height }
    }

    pub fn minimized(&self) -> bool {
        frame::is_minimized(raw())
    }

    pub fn resize(&self, size: ClientSize) {
        slot::call((), move || {
            frame::set_pixel_size(raw(), size.width, size.height)
        });
    }

    pub fn monitor_size(&self) -> Option<ClientSize> {
        frame::monitor_size(raw()).map(|(width, height)| ClientSize { width, height })
    }

    pub fn monitor_refresh_hz(&self) -> Option<f64> {
        frame::refresh_hz()
    }

    pub fn instance_extensions(&self) -> &'static [&'static str] {
        if VIDEO_OK.load(Ordering::Acquire) {
            surface::extensions()
        } else {
            &[]
        }
    }

    pub fn queue_family_can_present(
        &self,
        instance: GraphicsPtr,
        device: GraphicsPtr,
        queue_family: u32,
    ) -> bool {
        VIDEO_OK.load(Ordering::Acquire) && surface::can_present(instance, device, queue_family)
    }

    pub fn surface(&self, instance: GraphicsPtr) -> GraphicsPtr {
        slot::call(GraphicsPtr::NULL, move || surface::create(instance))
    }

    pub fn apply_settings(&self) {
        slot::call((), frame::apply_settings);
    }

    /// Reapply a live focus policy without inventing an SDL focus transition.
    pub fn notify_focus(&self) {
        slot::call((), || {
            if let Some(focus) = GameWindow::attached().focus() {
                hooks::focus(focus);
            }
        });
    }

    pub fn request_close(&self) {
        close::request();
        slot::call((), hooks::closed);
    }

    pub fn close_requested(&self) -> bool {
        close::requested()
    }

    pub fn subscribe_close(
        &self,
        callback: impl Fn() + Send + Sync + 'static,
    ) -> platform::sync::Subscription {
        close::subscribe(callback)
    }

    pub fn focus(&self) -> Option<Focus> {
        crate::view::focus().map(|inn| if inn { Focus::In } else { Focus::Out })
    }

    pub fn take_dirty(&self) -> bool {
        hooks::take_dirty()
    }

    pub fn set_presenter(&self, presenter: Presenter) {
        hooks::set(presenter);
    }

    pub fn handle(&self, event: &WindowEvent) {
        thread::handle_window(event);
    }

    pub fn probe_focus(&self, focus: Focus) {
        probe::focus(focus);
    }

    pub fn probe_escape(&self) {
        probe::escape();
    }

    pub fn probe_click(&self, where_: ProbeClick) -> bool {
        probe::click(where_)
    }
}

fn raw() -> *mut SDL_Window {
    slot::window_ptr() as *mut SDL_Window
}
