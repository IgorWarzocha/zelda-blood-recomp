//! One player session. The window thread calls [`Session::tick`]. The present
//! path calls [`Session::presented`]. Neither call creates an FSR device.

mod controls;
mod pixels;

use controls::Held;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cfg::Settings;
use input::{GameWindow, Sampler};

use crate::frame::{Error, NativeWork, OverlayFrame, PresentSample};
use crate::log::PerfLog;
use crate::menu::apply;
use crate::menu::{Menu, paint};
use crate::overlay::{self, Metrics, WindowRate};
use crate::timing::{FrameWaits, HostNanos, Overlay, PresentFrame, Timing, WAIT_KINDS, WaitKind};

pub struct Session {
    settings: Settings,
    menu: Menu,
    timing: Timing,
    rate: WindowRate,
    metrics: Metrics,
    log: PerfLog,
    pixels: pixels::Pixels,
    held: Held,
    frame: u64,
    last_present_ns: u64,
    present_times: Option<Vec<u64>>,
    fsr_assets: PathBuf,
    fsr_preset: cfg::FsrPreset,
    notice: Option<String>,
    last_heartbeat: Option<Instant>,
}

impl Session {
    pub fn new(settings: Settings, log_path: PathBuf, fsr_assets: PathBuf) -> Result<Self, Error> {
        let fsr_preset = cfg::FsrPreset::from_settings(&settings)?;
        eprintln!(
            "hud: guest presents count WSI acceptance, not host redraws or scanout. Worst gap includes the current gap and gaps ending in the last 2s. GPU pending is an upper bound from observed NVN completion, not GPU busy time. CPU is process share of total logical CPU capacity; F10 cycles full/off/fps"
        );
        let mode = settings
            .value("TOTK_PERF_OVERLAY")
            .unwrap_or_else(|_| "off".into());
        Ok(Self {
            settings,
            menu: Menu::new(),
            timing: Timing::new(overlay::overlay_mode(&mode)),
            rate: WindowRate::default(),
            metrics: Metrics::default(),
            log: PerfLog::new(log_path),
            pixels: pixels::Pixels::new(0),
            held: Held::default(),
            frame: 0,
            last_present_ns: 0,
            present_times: std::env::var_os("ZELDA_FRAME_CAUSAL_TRACE")
                .map(|_| Vec::with_capacity(256)),
            fsr_assets,
            fsr_preset,
            notice: None,
            last_heartbeat: None,
        })
    }

    pub fn tick(&mut self) -> Result<(), Error> {
        let size = GameWindow::attached().client_size();
        if size.width > 0 && size.height > 0 {
            self.menu.width = size.width as u32;
            self.menu.height = size.height as u32;
        }
        let controls = self.controls();
        let was_open = self.menu.open;
        let effects = apply(&mut self.menu, &mut self.settings, &controls);
        if self.menu.open != was_open {
            Sampler::new().menu(self.menu.open);
        }
        if effects.save {
            self.notice = self.settings.save().err().map(|error| error.to_string());
            let focus_policy = input::assume_focus();
            self.mirror_input(false)?;
            self.mirror_audio()?;
            if input::assume_focus() != focus_policy {
                GameWindow::attached().notify_focus();
            }
        }
        if effects.apply_window {
            self.mirror_window();
        }
        if effects.perf_start {
            self.log.start();
        }
        if effects.perf_stop {
            self.log.stop(&self.timing);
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
        if self.timing.overlay() == Overlay::Full {
            self.metrics.sample_system();
        }
        if self
            .last_heartbeat
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
        {
            self.last_heartbeat = Some(Instant::now());
            if let Ok(wall) = SystemTime::now().duration_since(UNIX_EPOCH) {
                eprintln!(
                    "hud.live: unix_ms={} {}",
                    wall.as_millis(),
                    overlay::live(&self.rate, &self.metrics)
                );
                eprintln!(
                    "present.counter: frames={} last_present_ns={}",
                    self.frame, self.last_present_ns
                );
                if let Some(times) = &mut self.present_times {
                    // Use the same completed presents as the counter. Batch the
                    // samples here, never read a clock or log on the present path.
                    let line = format!("present.times: frames={} ns={times:?}", self.frame);
                    eprintln!("{line}");
                    times.clear();
                }
            }
        }
        let mut overlay = overlay::text(&self.timing, &self.rate, &self.metrics);
        if let Some(notice) = &self.notice {
            if !overlay.is_empty() {
                overlay.push('\n');
            }
            overlay.push_str(notice);
        }
        if self.menu.open || !overlay.is_empty() {
            let bytes = (self.menu.width as usize)
                .checked_mul(self.menu.height as usize)
                .and_then(|pixels| pixels.checked_mul(4))
                .filter(|bytes| *bytes <= 256 * 1024 * 1024)
                .ok_or(Error::Dimensions)?;
            self.pixels.prepare(bytes);
            paint(
                self.pixels.paint(),
                &self.menu,
                &self.settings,
                &overlay,
                self.log.status(),
            );
        }
        Ok(())
    }

    /// A real presented frame. Does not open FSR and does not present again.
    pub fn presented(&mut self, sample: PresentSample) -> Result<(), Error> {
        let now_ns = sample.now_ns;
        if self.frame != 0 && now_ns <= self.last_present_ns {
            return Err(Error::Clock);
        }
        let interval = if self.frame == 0 {
            0
        } else {
            now_ns.saturating_sub(self.last_present_ns)
        };
        self.last_present_ns = now_ns;
        self.frame = self.frame.saturating_add(1);
        if let Some(times) = &mut self.present_times {
            times.push(now_ns);
        }
        Sampler::new().set_present_frame(self.frame);
        if self.frame == 1 {
            eprintln!("player: first guest presentation completed");
        }
        self.rate.push();
        let mut waits = [HostNanos::new(0); WAIT_KINDS];
        waits[WaitKind::Pace.index()] =
            HostNanos::new(sample.acquire_ns.saturating_add(sample.present_ns));
        self.timing.note_present(FrameWaits {
            frame: PresentFrame::new(self.frame),
            interval: HostNanos::new(interval),
            waits,
            replay: HostNanos::new(0),
        });
        self.metrics.presented(sample);
        self.log.note(&self.timing);
        Ok(())
    }

    pub(crate) fn register_native_work(
        &mut self,
        sample: impl Fn() -> Option<NativeWork> + Send + 'static,
    ) {
        self.metrics.native_work = Some(Box::new(sample));
        self.log.native = true;
    }

    pub fn movie_picture(&mut self, source: u64, sequence: u64, pts_ns: i64) {
        self.metrics.movie_picture(source, sequence, pts_ns);
    }

    pub fn movie_state(&mut self, source: u64, state: crate::MovieState) {
        self.metrics.movie_state(source, state);
    }

    pub fn validate_consumer(&self) -> Result<(), Error> {
        if self.fsr_preset.enabled() && !crate::runtime::scene_consumer_registered() {
            return Err(Error::FsrUnavailable {
                assets: self.fsr_assets.clone(),
            });
        }
        Ok(())
    }

    pub fn overlay_frame(&self) -> Result<Option<OverlayFrame>, Error> {
        // The independent overlay also paints pipeline preparation, before
        // the host can configure and validate the scene consumer.
        if !self.menu.open
            && self.timing.overlay() == Overlay::Off
            && self.notice.is_none()
        {
            return Ok(None);
        }
        let expected = (self.menu.width as usize)
            .checked_mul(self.menu.height as usize)
            .and_then(|pixels| pixels.checked_mul(4));
        let rgba = self.pixels.snapshot();
        if expected != Some(rgba.len()) || rgba.is_empty() {
            return Ok(None);
        }
        Ok(Some(OverlayFrame {
            width: self.menu.width,
            height: self.menu.height,
            rgba,
        }))
    }

    pub(crate) fn mirror_audio(&self) -> Result<(), Error> {
        audio::set_master_volume(self.settings.double("TOTK_VOLUME")? as f32).map_err(Error::Audio)
    }

    pub(crate) fn mirror_input(&self, initial: bool) -> Result<(), Error> {
        for key in [
            "FULLSCREEN",
            "WINDOW_SIZE",
            "PAD_DEVICE",
            "PAD_LAYOUT",
            "STICK_DEADZONE",
            "MOUSE_SENS",
            "MOTION",
            "RUMBLE_TRIGGERS",
            "RUMBLE_HD",
            "RUMBLE_CURVE",
            "RUMBLE_STRENGTH",
            "ASSUME_FOCUS",
            "OPERATION_MODE",
        ] {
            if !initial
                && self
                    .settings
                    .meta(key)?
                    .is_some_and(|meta| meta.apply == cfg::Apply::Restart)
            {
                continue;
            }
            input::set_live(key, &self.settings.value(&format!("TOTK_{key}"))?);
        }
        Ok(())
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
