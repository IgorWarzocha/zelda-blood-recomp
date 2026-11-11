//! Explicit host preparation UI, never a guest frame or a readiness substitute.
//! The existing image upload/present path owns its real GPU work and retirement.
use super::{Error, Executor};
use vk::graphics::{self as g, api as v};

const WIDTH: u32 = 960;
const HEIGHT: u32 = 540;
// Executor's guest resource allocator starts at one. Zero is reserved for this
// short-lived host image and is destroyed before interactive replay begins.
const IMAGE: u64 = 0;

pub(super) type Window = Box<dyn FnMut() -> Result<Option<[u32; 2]>, Error> + Send>;

pub(super) struct Screen {
    window: Window,
    created: bool,
    phase: &'static str,
    last: Option<std::time::Instant>,
    capture_only: bool,
}

impl Screen {
    pub(super) fn new(window: Window, capture_only: bool) -> Self {
        Self {
            window,
            created: false,
            phase: "",
            last: None,
            capture_only,
        }
    }

    pub(super) fn show(
        &mut self,
        gpu: &mut vk::GameRenderer,
        phase: &'static str,
        done: usize,
        total: usize,
    ) -> Result<(), Error> {
        // The SDL owner keeps processing input while a native compile blocks.
        // Check close/resize at every source or native-pipeline boundary.
        let Some([width, height]) = (self.window)()? else {
            return Ok(());
        };
        if width == 0 || height == 0 {
            return Ok(());
        }
        if self.phase == phase
            && done != total
            && self
                .last
                .is_some_and(|last| last.elapsed() < std::time::Duration::from_millis(100))
        {
            return Ok(());
        }
        let first = !self.created;
        if first {
            gpu.create_texture(
                IMAGE,
                &g::TextureSpec {
                    format: v::Format::R8G8B8A8_UNORM,
                    extent: v::Extent3D {
                        width: WIDTH,
                        height: HEIGHT,
                        depth: 1,
                    },
                    levels: 1,
                    layers: 1,
                    kind: v::ImageType::TYPE_2D,
                    view_kind: v::ImageViewType::TYPE_2D,
                    usage: v::ImageUsageFlags::TRANSFER_SRC | v::ImageUsageFlags::TRANSFER_DST,
                    view_formats: &[],
                },
            )
            .map_err(Error::Renderer)?;
            self.created = true;
        }
        let pixels = pixels(phase, done, total, self.capture_only);
        gpu.upload_texture(
            IMAGE,
            &[g::TextureUpload {
                level: 0,
                layer: 0,
                offset: v::Offset3D::default(),
                extent: v::Extent3D {
                    width: WIDTH,
                    height: HEIGHT,
                    depth: 1,
                },
                bytes: &pixels,
            }],
        )
        .map_err(Error::Renderer)?;
        // A zero-time WSI acquire can precede the compositor mapping the first
        // window. Give that initial loading screen a bounded chance to display.
        let attempts = if first { 30 } else { 1 };
        for attempt in 0..attempts {
            let outcome = gpu
                .present_guest(
                    IMAGE,
                    v::Rect2D::default().extent(v::Extent2D {
                        width: WIDTH,
                        height: HEIGHT,
                    }),
                    v::Extent2D { width, height },
                )
                .map_err(Error::Renderer)?;
            match outcome {
                vk::PresentOutcome::Displayed(()) => break,
                vk::PresentOutcome::NotDisplayed(reason) => {
                    if attempt + 1 == attempts {
                        eprintln!(
                            "nvn: preparation UI not displayed={reason:?}; native work readiness is independent of window availability"
                        );
                    } else {
                        (self.window)()?;
                        std::thread::sleep(std::time::Duration::from_millis(8));
                    }
                }
            }
        }
        self.phase = phase;
        self.last = Some(std::time::Instant::now());
        Ok(())
    }

    pub(super) fn finish(self, gpu: &mut vk::GameRenderer) -> Result<(), Error> {
        if self.created {
            gpu.destroy_texture(IMAGE).map_err(Error::Renderer)?;
        }
        Ok(())
    }
}

impl Executor {
    pub(super) fn preparation_progress(
        &mut self,
        phase: &'static str,
        done: usize,
        total: usize,
    ) -> Result<(), Error> {
        if let Some(screen) = self.preparation.as_mut() {
            screen.show(&mut self.gpu, phase, done, total)?;
        }
        Ok(())
    }
}

fn pixels(phase: &str, done: usize, total: usize, capture_only: bool) -> Vec<u8> {
    let mut pixels = [17, 22, 26, 255].repeat((WIDTH * HEIGHT) as usize);
    text(
        &mut pixels,
        if capture_only {
            "CAPTURE ONLY RUN"
        } else {
            "PREPARING GAME"
        },
        96,
        112,
        5,
        [232, 234, 225, 255],
    );
    text(
        &mut pixels,
        if capture_only {
            "LEGACY SHADER MIGRATION"
        } else {
            "KNOWN PIPELINE VARIANTS"
        },
        98,
        178,
        2,
        [149, 167, 163, 255],
    );
    text(&mut pixels, phase, 98, 256, 3, [232, 234, 225, 255]);
    text(
        &mut pixels,
        &format!("{done} / {total}"),
        98,
        302,
        3,
        [149, 167, 163, 255],
    );
    rect(&mut pixels, 98, 356, 760, 8, [45, 57, 59, 255]);
    let completed = if total == 0 {
        if phase == "READY" { 760 } else { 0 }
    } else {
        (760u128 * done.min(total) as u128 / total as u128) as u32
    };
    rect(&mut pixels, 98, 356, completed, 8, [117, 183, 153, 255]);
    text(
        &mut pixels,
        if capture_only {
            "NOT A READINESS OR PERFORMANCE CHECK"
        } else {
            "NEW RENDER STATES ARE DISCOVERED IN GAME"
        },
        98,
        430,
        2,
        [149, 167, 163, 255],
    );
    pixels
}

fn rect(pixels: &mut [u8], x: u32, y: u32, width: u32, height: u32, color: [u8; 4]) {
    for row in y..(y + height).min(HEIGHT) {
        for col in x..(x + width).min(WIDTH) {
            let at = ((row * WIDTH + col) * 4) as usize;
            pixels[at..at + 4].copy_from_slice(&color);
        }
    }
}

fn text(pixels: &mut [u8], value: &str, x: u32, y: u32, scale: u32, color: [u8; 4]) {
    for (index, letter) in value.bytes().enumerate() {
        for (row, bits) in glyph(letter).into_iter().enumerate() {
            for col in 0..5 {
                if bits & (1 << (4 - col)) != 0 {
                    rect(
                        pixels,
                        x + (index as u32 * 6 + col) * scale,
                        y + row as u32 * scale,
                        scale,
                        scale,
                        color,
                    );
                }
            }
        }
    }
}

fn glyph(letter: u8) -> [u8; 7] {
    match letter {
        b'A' => [14, 17, 17, 31, 17, 17, 17],
        b'B' => [30, 17, 17, 30, 17, 17, 30],
        b'C' => [14, 17, 16, 16, 16, 17, 14],
        b'D' => [30, 17, 17, 17, 17, 17, 30],
        b'E' => [31, 16, 16, 30, 16, 16, 31],
        b'F' => [31, 16, 16, 30, 16, 16, 16],
        b'G' => [14, 17, 16, 23, 17, 17, 15],
        b'H' => [17, 17, 17, 31, 17, 17, 17],
        b'I' => [14, 4, 4, 4, 4, 4, 14],
        b'J' => [7, 2, 2, 2, 18, 18, 12],
        b'K' => [17, 18, 20, 24, 20, 18, 17],
        b'L' => [16, 16, 16, 16, 16, 16, 31],
        b'M' => [17, 27, 21, 21, 17, 17, 17],
        b'N' => [17, 25, 21, 19, 17, 17, 17],
        b'O' => [14, 17, 17, 17, 17, 17, 14],
        b'P' => [30, 17, 17, 30, 16, 16, 16],
        b'Q' => [14, 17, 17, 17, 21, 18, 13],
        b'R' => [30, 17, 17, 30, 20, 18, 17],
        b'S' => [15, 16, 16, 14, 1, 1, 30],
        b'T' => [31, 4, 4, 4, 4, 4, 4],
        b'U' => [17, 17, 17, 17, 17, 17, 14],
        b'V' => [17, 17, 17, 17, 17, 10, 4],
        b'W' => [17, 17, 17, 21, 21, 21, 10],
        b'X' => [17, 17, 10, 4, 10, 17, 17],
        b'Y' => [17, 17, 10, 4, 4, 4, 4],
        b'Z' => [31, 1, 2, 4, 8, 16, 31],
        b'0' => [14, 17, 19, 21, 25, 17, 14],
        b'1' => [4, 12, 4, 4, 4, 4, 14],
        b'2' => [14, 17, 1, 2, 4, 8, 31],
        b'3' => [30, 1, 1, 14, 1, 1, 30],
        b'4' => [2, 6, 10, 18, 31, 2, 2],
        b'5' => [31, 16, 16, 30, 1, 1, 30],
        b'6' => [14, 16, 16, 30, 17, 17, 14],
        b'7' => [31, 1, 2, 4, 8, 8, 8],
        b'8' => [14, 17, 17, 14, 17, 17, 14],
        b'9' => [14, 17, 17, 15, 1, 1, 14],
        b'/' => [1, 2, 2, 4, 8, 8, 16],
        _ => [0; 7],
    }
}
