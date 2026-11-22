//! Configure, start, stop, reset, and flush. `ov_configure` through `ov_flush`.

use crate::Error;
use crate::movie::{INPUT_BUFFERS, Movie, OUTPUT_BUFFERS, Phase, Status};

const INPUT_CAP: usize = 2 << 20;

impl Movie {
    pub fn configure(&mut self, mime: &str, width: i32, height: i32) -> Result<Status, Error> {
        if self.format != crate::movie::FORMAT_NV12 {
            return Ok(Status::Unsupported);
        }
        if mime != "video/x-vnd.on2.vp9"
            || width <= 0
            || height <= 0
            || width > 8192
            || height > 8192
            || (width | height) & 1 != 0
        {
            return Ok(Status::Unsupported);
        }
        self.width = width;
        self.height = height;
        let bytes = frame_bytes(width, height);
        self.inputs = (0..INPUT_BUFFERS).map(|_| vec![0; INPUT_CAP]).collect();
        self.outputs = (0..OUTPUT_BUFFERS).map(|_| vec![0; bytes]).collect();
        self.output_bytes = vec![0; OUTPUT_BUFFERS];
        self.held = vec![false; OUTPUT_BUFFERS];
        self.reset_queues();
        self.format_sent = false;
        self.vp9 = Some(crate::vp9_decode::Engine::open(
            width as u32,
            height as u32,
            4,
        )?);
        self.configured = true;
        self.started = false;
        self.phase = Phase::Configured;
        self.last_error = Status::Ok;
        Ok(Status::Ok)
    }

    pub fn start(&mut self) -> Result<Status, Error> {
        if !self.configured {
            return Ok(Status::NotConfigured);
        }
        self.started = true;
        self.phase = Phase::Started;
        Ok(Status::Ok)
    }

    pub fn stop(&mut self) -> Result<Status, Error> {
        self.release_buffers();
        self.phase = Phase::Stopped;
        Ok(Status::Ok)
    }

    pub fn reset(&mut self) -> Result<Status, Error> {
        self.release_buffers();
        self.last_error = Status::Ok;
        self.phase = Phase::Idle;
        Ok(Status::Ok)
    }

    pub fn flush(&mut self) -> Result<Status, Error> {
        if self.configured {
            let width = self.width as u32;
            let height = self.height as u32;
            self.vp9 = Some(crate::vp9_decode::Engine::open(width, height, 4)?);
            self.reset_queues();
        }
        Ok(Status::Ok)
    }

    pub(crate) fn reset_queues(&mut self) {
        self.free_inputs = (0..INPUT_BUFFERS as i32).collect();
        self.held.fill(false);
        self.pending.clear();
        self.ready.clear();
        self.decoded.clear();
        self.eos_in = false;
        self.t0 = 0;
        self.pts0 = 0;
        self.last_pts = 0;
    }

    fn release_buffers(&mut self) {
        self.vp9 = None;
        self.inputs.clear();
        self.outputs.clear();
        self.configured = false;
        self.started = false;
        self.reset_queues();
    }
}

pub fn frame_bytes(width: i32, height: i32) -> usize {
    let width = width.max(0) as usize;
    let height = height.max(0) as usize;
    width * height + (width / 2) * (height / 2) * 2
}
