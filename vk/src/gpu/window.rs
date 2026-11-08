//! One desktop window, used only to obtain a presentable surface.
//!
//! The caller decides which device presents. This does not choose a GPU.

use std::time::{Duration, Instant};

use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowId};

use super::present::Presented;
use crate::error::Error;

pub(super) fn with_window<F>(present: F) -> Result<Presented, Error>
where
    F: FnOnce(RawDisplayHandle, RawWindowHandle) -> Result<Presented, Error>,
{
    let event_loop = EventLoop::new().map_err(|_| Error::Surface)?;
    let mut app = App {
        window: None,
        present: Some(present),
        result: None,
        started: Instant::now(),
    };
    event_loop.run_app(&mut app).map_err(|_| Error::Surface)?;
    app.result.unwrap_or(Err(Error::Surface))
}

struct App<F> {
    window: Option<Window>,
    present: Option<F>,
    result: Option<Result<Presented, Error>>,
    started: Instant,
}

impl<F> ApplicationHandler for App<F>
where
    F: FnOnce(RawDisplayHandle, RawWindowHandle) -> Result<Presented, Error>,
{
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attributes = Window::default_attributes()
            .with_title("zelda-rust")
            .with_inner_size(winit::dpi::PhysicalSize::new(64, 64))
            .with_resizable(false);
        match event_loop.create_window(attributes) {
            Ok(window) => {
                window.request_redraw();
                self.window = Some(window);
            }
            Err(_) => {
                self.result = Some(Err(Error::Surface));
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if self.result.is_some() {
            return;
        }
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) if size.width > 0 && size.height > 0 => {
                self.present_once(event_loop)
            }
            WindowEvent::RedrawRequested => self.present_once(event_loop),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.result.is_some() {
            return;
        }
        if self.started.elapsed() > Duration::from_secs(2) {
            self.result = Some(Err(Error::Surface));
            event_loop.exit();
        }
    }
}

impl<F> App<F>
where
    F: FnOnce(RawDisplayHandle, RawWindowHandle) -> Result<Presented, Error>,
{
    fn present_once(&mut self, event_loop: &ActiveEventLoop) {
        let Some(window) = self.window.as_ref() else {
            return;
        };
        let Ok(display) = window.display_handle() else {
            self.result = Some(Err(Error::Surface));
            event_loop.exit();
            return;
        };
        let Ok(handle) = window.window_handle() else {
            self.result = Some(Err(Error::Surface));
            event_loop.exit();
            return;
        };
        let display = display.as_raw();
        let handle = handle.as_raw();
        let Some(present) = self.present.take() else {
            return;
        };
        self.result = Some(present(display, handle));
        event_loop.exit();
    }
}
