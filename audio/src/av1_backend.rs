//! Decode backend ownership stays on the existing bounded AV1 worker. Both
//! implementations publish completed NV12 bytes, never a GPU-completion claim.
use crate::Error;
use crate::av1_decode::{self, PictureOut, Surface};
use crate::av1_gpu::{VideoDevice, movie::MovieDecoder};
use crate::codec::Packet;
use std::collections::VecDeque;
use std::sync::Arc;

pub(crate) enum Engine {
    Cpu(av1_decode::Engine),
    Video(Video),
}

impl Engine {
    pub(crate) fn open() -> Result<Self, Error> {
        match std::env::var("ZELDA_AV1_DECODER").as_deref() {
            Ok("vulkan") | Err(std::env::VarError::NotPresent) => {
                match VideoDevice::new().and_then(|device| {
                    super::av1_gpu::check_capabilities(&device)?;
                    Ok(device)
                }) {
                    Ok(device) => {
                        eprintln!(
                            "codec.av1 native_decoder=vulkan-video device={} handoff=persistent-DPB-to-mapped-NV12-to-real-guest-planes",
                            device.name
                        );
                        return Ok(Self::Video(Video::new(device)));
                    }
                    Err(error) => {
                        eprintln!("codec.av1 Vulkan Video capability fallback=dav1d reason={error}")
                    }
                }
            }
            Ok("dav1d") => {}
            _ => return Err(Error::Rejected("ZELDA_AV1_DECODER must be dav1d or vulkan")),
        }
        av1_decode::Engine::open().map(Self::Cpu)
    }

    pub(crate) fn flush(&mut self) {
        match self {
            Self::Cpu(cpu) => cpu.flush(),
            Self::Video(video) => *video = Video::new(video.device.clone()),
        }
    }

    pub(crate) fn take_trailing_eos(&mut self) -> bool {
        match self {
            Self::Cpu(cpu) => cpu.take_trailing_eos(),
            Self::Video(video) => std::mem::take(&mut video.trailing_eos),
        }
    }

    pub(crate) fn backpressured(&self) -> bool {
        matches!(self, Self::Video(video) if !video.movie.readback_available())
    }

    pub(crate) fn drain(
        &mut self,
        waiting: usize,
        packets: &mut VecDeque<Packet>,
    ) -> Result<Vec<PictureOut>, Error> {
        match self {
            Self::Cpu(cpu) => cpu.drain(waiting, packets),
            Self::Video(video) => video.drain(waiting, packets),
        }
    }
}

struct Pending {
    ticket: crate::av1_gpu::ReadbackTicket,
    width: u16,
    height: u16,
    pitch: u32,
    pts: i64,
    end: bool,
}

struct Showing {
    picture: crate::av1_gpu::movie::Shown,
    pts: i64,
    end: bool,
}

pub(crate) struct Video {
    device: Arc<VideoDevice>,
    movie: MovieDecoder,
    pending: VecDeque<Pending>,
    showing: VecDeque<Showing>,
    ended: bool,
    produced: bool,
    trailing_eos: bool,
    admission_reported: bool,
}

impl Video {
    fn new(device: Arc<VideoDevice>) -> Self {
        Self {
            movie: MovieDecoder::new(device.clone()),
            device,
            pending: VecDeque::new(),
            showing: VecDeque::new(),
            ended: false,
            produced: false,
            trailing_eos: false,
            admission_reported: false,
        }
    }

    fn drain(
        &mut self,
        waiting: usize,
        packets: &mut VecDeque<Packet>,
    ) -> Result<Vec<PictureOut>, Error> {
        let mut output = Vec::new();
        while output.len() < waiting {
            // Admit independently owned bitstreams/transfers before waiting for
            // the oldest host-visible pixels. The worker separately bounds its
            // published lookahead; this private GPU window is three pictures.
            while self.pending.len() < crate::av1_gpu::IN_FLIGHT && self.movie.readback_available()
            {
                if self.showing.is_empty() {
                    if self.ended {
                        break;
                    }
                    let Some(packet) = packets.pop_front() else {
                        break;
                    };
                    self.admit(packet)?;
                }
                if let Some(shown) = self.showing.pop_front() {
                    self.enqueue(shown)?;
                }
            }
            let picture = if !self.pending.is_empty() {
                self.finish_oldest()?
            } else {
                break;
            };
            output.push(picture);
        }
        if self.trailing_eos {
            if let Some(last) = output.last_mut() {
                last.end = true;
                self.trailing_eos = false;
            }
        }
        Ok(output)
    }

    fn admit(&mut self, packet: Packet) -> Result<(), Error> {
        if !packet.data.is_empty() {
            let shown = self.movie.decode(&packet.data).map_err(video_error)?;
            // Hold the remaining shown surfaces if physical mappings are pinned.
            // No later temporal unit may reuse their DPB before their transfers.
            for picture in shown {
                self.showing.push_back(Showing {
                    picture,
                    pts: packet.pts_ns,
                    end: false,
                });
                self.produced = true;
            }
        }
        if packet.end_of_stream {
            self.ended = true;
            if let Some(last) = self.showing.back_mut() {
                last.end = true;
            } else if let Some(last) = self.pending.back_mut() {
                last.end = true;
            } else if self.produced {
                self.trailing_eos = true;
            } else {
                return Err(Error::Rejected(
                    "codec: AV1 end of movie without a decoded picture",
                ));
            }
        }
        Ok(())
    }

    fn enqueue(&mut self, shown: Showing) -> Result<(), Error> {
        let Showing { picture, pts, end } = shown;
        let width = u16::try_from(picture.width)
            .map_err(|_| Error::Rejected("codec: AV1 width overflows"))?;
        let height = u16::try_from(picture.height)
            .map_err(|_| Error::Rejected("codec: AV1 height overflows"))?;
        let pitch = picture.width.next_multiple_of(2);
        let ticket = self
            .movie
            .enqueue_readback(picture, pitch)
            .map_err(video_error)?;
        self.pending.push_back(Pending {
            ticket,
            width,
            height,
            pitch,
            pts,
            end,
        });
        if !self.admission_reported && self.pending.len() == crate::av1_gpu::IN_FLIGHT {
            eprintln!(
                "codec.av1 video_admission queued_readbacks={} before_host_consumption=true; admitted work, not physical concurrency",
                self.pending.len()
            );
            self.admission_reported = true;
        }
        Ok(())
    }

    fn finish_oldest(&mut self) -> Result<PictureOut, Error> {
        let pending = self
            .pending
            .pop_front()
            .ok_or(Error::Rejected("codec: video readback ownership missing"))?;
        let mut nv12 = self
            .movie
            .finish_readback(pending.ticket)
            .map_err(video_error)?;
        let Pending {
            width,
            height,
            pitch,
            pts,
            end,
            ..
        } = pending;
        // Vulkan requires even NV12 pitch; odd guest widths require compact
        // luma rows. Normal even-width movies retain the completed mapping.
        if pitch != u32::from(width) {
            let mut packed = nv12.as_slice().to_vec();
            let w = usize::from(width);
            let h = usize::from(height);
            let p = pitch as usize;
            for row in 0..h {
                packed.copy_within(row * p..row * p + w, row * w);
            }
            packed.copy_within(p * h.., w * h);
            packed.truncate(w * h + p * h.div_ceil(2));
            nv12 = packed.into();
        }
        Ok(PictureOut {
            image: Surface {
                width,
                height,
                nv12,
            },
            pts,
            end,
        })
    }
}

fn video_error(error: String) -> Error {
    // A midstream switch cannot reconstruct AV1 references without replaying
    // compressed history. Report the actual failure rather than publish stale
    // pixels, reset the stream silently, or claim a guest fence completed.
    eprintln!("codec.av1 Vulkan Video decode failure: {error}");
    Error::Rejected("codec: Vulkan Video AV1 decode failed")
}
