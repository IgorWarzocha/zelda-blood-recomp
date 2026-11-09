//! One player session. The window thread calls [`Session::tick`]. The present
//! path calls [`presented`]. Neither call creates an FSR device.

use std::sync::{Mutex, OnceLock};

use cfg::Settings;
use diag::perf::Timing;
use diag::{HostNanos, PresentFrame};
use input::{GameWindow, KeyId, KeyboardMouse, Sampler};

use crate::log::PerfLog;
use crate::menu::{Controls, apply};
use crate::menu::{Menu, paint};
use crate::overlay::{self, WindowRate};

pub struct Session {
    settings: Settings,
    menu: Menu,
    timing: Timing,
    rate: WindowRate,
    log: PerfLog,
    pixels: Vec<u8>,
    held: Held,
    frame: u64,
    last_present_ns: u64,
}

#[derive(Default)]
struct Held {
    f1: bool,
    escape: bool,
    f10: bool,
    up: bool,
    down: bool,
    left: bool,
    right: bool,
    accept: bool,
    cancel: bool,
    tab_next: bool,
    tab_prev: bool,
    click: bool,
}

impl Session {
    pub fn new(settings: Settings) -> Self {
        let mode = settings
            .value("TOTK_PERF_OVERLAY")
            .unwrap_or_else(|_| "off".into());
        Self {
            settings,
            menu: Menu::new(),
            timing: Timing::new(overlay::overlay_mode(&mode)),
            rate: WindowRate::default(),
            log: PerfLog::new(),
            pixels: vec![0; 1280 * 720 * 4],
            held: Held::default(),
            frame: 0,
            last_present_ns: 0,
        }
    }

    pub fn tick(&mut self) {
        let size = GameWindow::attached().client_size();
        if size.width > 0 && size.height > 0 {
            self.menu.width = size.width as u32;
            self.menu.height = size.height as u32;
        }
        let bytes = self.menu.width as usize * self.menu.height as usize * 4;
        if self.pixels.len() != bytes {
            self.pixels.resize(bytes, 0);
        }
        let controls = self.controls();
        let mut sampler = Sampler::new();
        let effects = apply(&mut self.menu, &mut self.settings, &controls);
        sampler.menu(self.menu.open);
        if effects.save {
            let _ = self.settings.save();
        }
        if effects.apply_window {
            self.mirror_window();
        }
        if effects.perf_start {
            self.log.start();
        }
        if effects.perf_stop && self.log.stop(&self.timing) {
            // The path is the saved file. The menu shows "saved".
        }
        if effects.quit {
            if self.log.status() == "recording" {
                let _ = self.log.stop(&self.timing);
            }
            GameWindow::attached().request_close();
        }
        if let Ok(mode) = self.settings.value("TOTK_PERF_OVERLAY") {
            self.timing.set_overlay(overlay::overlay_mode(&mode));
        }
        let overlay = overlay::text(&self.timing, &self.rate);
        paint(
            &mut self.pixels,
            &self.menu,
            &self.settings,
            &overlay,
            self.log.status(),
        );
    }

    /// A real presented frame. Does not open FSR and does not present again.
    pub fn presented(&mut self, now_ns: u64) {
        let interval = if self.last_present_ns == 0 {
            0
        } else {
            now_ns.saturating_sub(self.last_present_ns)
        };
        self.last_present_ns = now_ns;
        self.frame = self.frame.saturating_add(1);
        self.rate.push(now_ns);
        self.timing.note_present(diag::perf::FrameWaits {
            frame: PresentFrame::new(self.frame),
            interval: HostNanos::new(interval),
            waits: overlay::zero_waits(),
            replay: HostNanos::new(0),
        });
        self.log.note(&self.timing);
    }

    pub fn fsr_request(&self) -> Option<fsr::Request> {
        if !self.settings.boolean("TOTK_FSR411").unwrap_or(false) {
            return None;
        }
        let assets = self
            .settings
            .get("TOTK_FSR411_ASSETS")
            .ok()
            .flatten()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "build/fsr411".into());
        let (width, height) = output_size(&self.settings);
        Some(fsr::Request {
            assets: std::path::PathBuf::from(assets),
            ultra_performance: false,
            output_width: width,
            output_height: height,
        })
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    fn controls(&mut self) -> Controls {
        let mut sampler = Sampler::new();
        let pad = sampler.poll_ui();
        let menu_edge = sampler.take_menu_edge();
        let overlay_edge = sampler.take_overlay_edge();
        let keys = KeyboardMouse;
        let pointer = keys.pointer();
        let f1 = keys.f1_down();
        let escape = keys.escape_down();
        let f10 = keys.f10_down();
        let up = keys.key_down(KeyId::UP)
            || pad.buttons.contains(input::Action::Up)
            || pad.buttons.contains(input::Action::StickLUp);
        let down = keys.key_down(KeyId::DOWN)
            || pad.buttons.contains(input::Action::Down)
            || pad.buttons.contains(input::Action::StickLDown);
        let left = keys.key_down(KeyId::LEFT)
            || pad.buttons.contains(input::Action::Left)
            || pad.buttons.contains(input::Action::StickLLeft);
        let right = keys.key_down(KeyId::RIGHT)
            || pad.buttons.contains(input::Action::Right)
            || pad.buttons.contains(input::Action::StickLRight);
        let accept = keys.key_down(KeyId::ENTER) || pad.buttons.contains(input::Action::A);
        let cancel = pad.buttons.contains(input::Action::B);
        let tab_next = keys.key_down(KeyId::E) || pad.buttons.contains(input::Action::R);
        let tab_prev = keys.key_down(KeyId::Q) || pad.buttons.contains(input::Action::L);
        let click = keys.key_down(KeyId::MOUSE_L);
        let controls = Controls {
            toggle_menu: edge(f1, self.held.f1) || menu_edge,
            cancel: edge(escape, self.held.escape) || edge(cancel, self.held.cancel),
            overlay: edge(f10, self.held.f10) || overlay_edge,
            up: edge(up, self.held.up),
            down: edge(down, self.held.down),
            left: edge(left, self.held.left),
            right: edge(right, self.held.right),
            accept: edge(accept, self.held.accept),
            tab_next: edge(tab_next, self.held.tab_next),
            tab_prev: edge(tab_prev, self.held.tab_prev),
            click: edge(click, self.held.click),
            pointer,
        };
        self.held = Held {
            f1,
            escape,
            up,
            down,
            left,
            right,
            accept,
            cancel,
            tab_next,
            tab_prev,
            click,
            f10,
        };
        controls
    }

    fn mirror_window(&self) {
        if let Ok(value) = self.settings.value("TOTK_FULLSCREEN") {
            input::set_live("FULLSCREEN", &value);
        }
        if let Ok(value) = self.settings.value("TOTK_WINDOW_SIZE") {
            input::set_live("WINDOW_SIZE", &value);
        }
        GameWindow::attached().apply_settings();
    }
}

fn edge(now: bool, was: bool) -> bool {
    now && !was
}

fn output_size(settings: &Settings) -> (u32, u32) {
    let Ok(text) = settings.value("TOTK_OUTPUT_RES") else {
        return (1920, 1080);
    };
    let Some((w, h)) = text.split_once('x') else {
        return (1920, 1080);
    };
    let Ok(width) = w.parse::<u32>() else {
        return (1920, 1080);
    };
    let Ok(height) = h.parse::<u32>() else {
        return (1920, 1080);
    };
    if width == 0 || height == 0 {
        (1920, 1080)
    } else {
        (width, height)
    }
}

pub fn presented(now_ns: u64) {
    with_session(|session| session.presented(now_ns));
}

pub fn fsr_request() -> Option<fsr::Request> {
    let mutex = session();
    let guard = mutex.lock().unwrap_or_else(|err| err.into_inner());
    guard.as_ref().and_then(Session::fsr_request)
}

pub fn pixels() -> Vec<u8> {
    let mutex = session();
    let guard = mutex.lock().unwrap_or_else(|err| err.into_inner());
    guard
        .as_ref()
        .map(|session| session.pixels().to_vec())
        .unwrap_or_default()
}

pub(crate) fn with_session(update: impl FnOnce(&mut Session)) {
    let mutex = session();
    let mut guard = mutex.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(session) = guard.as_mut() {
        update(session);
    }
}

pub(crate) fn session() -> &'static Mutex<Option<Session>> {
    static SESSION: OnceLock<Mutex<Option<Session>>> = OnceLock::new();
    SESSION.get_or_init(|| Mutex::new(Settings::init().ok().map(Session::new)))
}
