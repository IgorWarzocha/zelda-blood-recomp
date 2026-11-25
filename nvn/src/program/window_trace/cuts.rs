//! Two passive prefixes in the *same* driver submit as the exact observed
//! graphics commands. There are no extra submissions or completion waits.
//! Only operation zero of an actual encoded program is safe to prefix:
//! a retained bridge or earlier writer inside the command makes it unknown.
use super::{Active, Data, Trace};
use crate::{
    Device, DrawArgs, Program, Surface, WeakSurface,
    readback::{FadeRead, FadeValues, ImageSamples, PixelRead, PixelSummary},
    scene::{FADE_FRAGMENT, FADE_VERTEX, FINAL_BLIT},
};
use std::borrow::Cow;

#[derive(Default)]
pub(crate) struct Prefixes {
    cuts: Vec<Cut>,
}

struct Cut {
    index: usize,
    program: Program,
    read: Option<Read>,
}

enum Read {
    Overlay(FadeRead),
    Blit(WeakSurface, PixelRead),
}

type Position = (u64, usize, usize);

#[derive(Default)]
pub(super) struct Accepted {
    overlay: Option<(Position, FadeRead)>,
    blit: Option<Blit>,
}

struct Blit {
    position: Position,
    target: WeakSurface,
    canvas_writer: Option<Position>,
    read: PixelRead,
}

pub(crate) struct Reads {
    blit: Blit,
    overlay: Option<FadeRead>,
}

#[derive(Debug)]
pub struct FadeReport {
    /// (NVN submit, program ordinal, encoded operation ordinal).
    pub final_blit: Position,
    pub post_ui_canvas_writer: Option<Position>,
    pub post_ui_canvas: Result<PixelSummary, crate::Error>,
    pub overlay_inputs: Option<Result<FadeValues, crate::Error>>,
}

impl Trace {
    pub(crate) fn prepare_cuts(&self, device: &Device, lists: &[Program]) -> Prefixes {
        let Some(active) = &self.active else {
            return Prefixes::default();
        };
        if active.cuts.overlay.is_some() && active.cuts.blit.is_some() {
            return Prefixes::default();
        }
        let mut result = Prefixes::default();
        let mut overlay = active.cuts.overlay.is_some();
        let mut blit = active.cuts.blit.is_some();
        for (index, program) in lists.iter().enumerate() {
            let writes = &program
                .0
                .encoding()
                .expect("validated native list")
                .window_writes;
            for row in &writes.rows {
                let Data::Draw(launch, 0) = &row.data else {
                    continue;
                };
                if !row.may_write {
                    continue;
                }
                let Some(draw) = launch.window_draw() else {
                    continue;
                };
                let Some(diagnostics) = &draw.diagnostics else {
                    continue;
                };
                let DrawArgs::Indexed(ash::vk::DrawIndexedIndirectCommand {
                    index_count: count,
                    instance_count: 1,
                    ..
                }) = draw.args
                else {
                    continue;
                };
                let is_overlay = !overlay
                    && count == 30
                    && row.surface == active.canvas
                    && diagnostics.sources == [FADE_VERTEX, FADE_FRAGMENT];
                let is_blit = !blit
                    && count == 6
                    && row.surface != active.canvas
                    && diagnostics.sources == FINAL_BLIT
                    && launch.bound_sampled_surface(&active.canvas);
                if !is_overlay && !is_blit {
                    continue;
                }
                if row.seq != 0 {
                    eprintln!(
                        "nvn.scene_fade epoch={} program={index} op={} cut={} unknown(noninitial encoded op)",
                        active.epoch,
                        row.seq,
                        if is_overlay { "overlay" } else { "post_ui" },
                    );
                    continue;
                }
                let prepared = if is_overlay {
                    overlay = true;
                    FadeRead::compile(device, diagnostics)
                        .map(|pair| pair.map(|(p, reads)| (p, Read::Overlay(reads))))
                } else {
                    blit = true;
                    Self::prepare_blit(device, active, &row.surface)
                };
                match prepared {
                    Ok(Some((program, read))) => result.cuts.push(Cut {
                        index,
                        program,
                        read: Some(read),
                    }),
                    Ok(None) => eprintln!(
                        "nvn.scene_fade epoch={} cut={} unknown(no admitted source)",
                        active.epoch,
                        if is_overlay { "overlay" } else { "post_ui" }
                    ),
                    Err(error) => eprintln!(
                        "nvn.scene_fade epoch={} cut={} unknown({error})",
                        active.epoch,
                        if is_overlay { "overlay" } else { "post_ui" }
                    ),
                }
            }
            if overlay && blit {
                break;
            }
        }
        result
    }

    fn prepare_blit(
        device: &Device,
        active: &Active,
        target: &WeakSurface,
    ) -> Result<Option<(Program, Read)>, crate::Error> {
        let Some(canvas) = active.canvas.upgrade() else {
            return Ok(None);
        };
        let sample = ImageSamples::new(device, &canvas, None)?;
        let program = device.compile(|r| r.record_image_samples(&sample))?;
        Ok(Some((
            program,
            Read::Blit(target.clone(), sample.readback()),
        )))
    }
}

impl Prefixes {
    /// The wait belongs before diagnostics inserted for this input, not just
    /// before its body. Earlier diagnostics remain in the earlier prefix.
    pub(crate) fn before(&self, index: usize) -> usize {
        index + self.cuts.partition_point(|cut| cut.index < index)
    }

    pub(crate) fn interleave<'a>(&self, lists: &'a [Program]) -> Cow<'a, [Program]> {
        if self.cuts.is_empty() {
            return Cow::Borrowed(lists);
        }
        let mut prefixes = self.cuts.iter().peekable();
        let mut merged = Vec::with_capacity(lists.len() + self.cuts.len());
        for (index, program) in lists.iter().enumerate() {
            while prefixes.peek().is_some_and(|cut| cut.index == index) {
                merged.push(prefixes.next().unwrap().program.clone());
            }
            merged.push(program.clone());
        }
        Cow::Owned(merged)
    }

    pub(crate) fn accepted(&mut self, trace: &mut Trace, value: u64, index: usize) {
        let Some(active) = &mut trace.active else {
            return;
        };
        let Some(read) = self
            .cuts
            .iter_mut()
            .find(|p| p.index == index)
            .and_then(|p| p.read.take())
        else {
            return;
        };
        let position = (value, index, 0);
        match read {
            Read::Overlay(read) => active.cuts.overlay = Some((position, read)),
            Read::Blit(target, read) => {
                active.cuts.blit = Some(Blit {
                    position,
                    target,
                    canvas_writer: active.latest_canvas,
                    read,
                });
            }
        }
    }
}

impl Accepted {
    pub(super) fn complete(self, window: &Surface, last_write: Option<Position>) -> Option<Reads> {
        let blit = self.blit?;
        if !blit.target.matches(window) || last_write != Some(blit.position) {
            return None;
        }
        let overlay = self
            .overlay
            .filter(|(position, _)| blit.canvas_writer == Some(*position))
            .map(|(_, read)| read);
        Some(Reads { blit, overlay })
    }
}

impl Reads {
    pub(crate) fn summarize_completed(self) -> FadeReport {
        FadeReport {
            final_blit: self.blit.position,
            post_ui_canvas_writer: self.blit.canvas_writer,
            post_ui_canvas: self.blit.read.summarize_completed(),
            overlay_inputs: self.overlay.map(FadeRead::summarize_completed),
        }
    }
}
