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
            Ok("vulkan") => match VideoDevice::new().and_then(|device| {
                super::av1_gpu::check_capabilities(&device)?;
                Ok(device)
            }) {
                Ok(device) => {
                    eprintln!(
                        "codec.av1 native_decoder=vulkan-video experimental=true device={} handoff=persistent-DPB-to-mapped-NV12-to-real-guest-planes",
                        device.name
                    );
                    return Ok(Self::Video(Video::new(device)));
                }
                Err(error) => {
                    eprintln!("codec.av1 Vulkan Video capability fallback=dav1d reason={error}")
                }
            },
            Ok("dav1d") | Err(std::env::VarError::NotPresent) => {}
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

pub(crate) struct Video {
    device: Arc<VideoDevice>,
    movie: MovieDecoder,
    ready: VecDeque<PictureOut>,
    ended: bool,
    produced: bool,
    trailing_eos: bool,
}

impl Video {
    fn new(device: Arc<VideoDevice>) -> Self {
        Self {
            movie: MovieDecoder::new(device.clone()),
            device,
            ready: VecDeque::new(),
            ended: false,
            produced: false,
            trailing_eos: false,
        }
    }

    fn drain(
        &mut self,
        waiting: usize,
        packets: &mut VecDeque<Packet>,
    ) -> Result<Vec<PictureOut>, Error> {
        let mut output = Vec::new();
        while output.len() < waiting {
            if let Some(picture) = self.ready.pop_front() {
                output.push(picture);
                continue;
            }
            if self.ended {
                break;
            }
            let Some(packet) = packets.pop_front() else {
                break;
            };
            if !packet.data.is_empty() {
                let shown = self.movie.decode(&packet.data).map_err(video_error)?;
                // Copy each shown DPB picture before accepting another temporal
                // unit, which may reuse that slot. The queued NV12 owns its bytes.
                for picture in shown {
                    let width = u16::try_from(picture.width)
                        .map_err(|_| Error::Rejected("codec: AV1 width overflows"))?;
                    let height = u16::try_from(picture.height)
                        .map_err(|_| Error::Rejected("codec: AV1 height overflows"))?;
                    let pitch = picture.width.next_multiple_of(2);
                    let mut nv12 = vec![0; super::av1_gpu::nv12_size(picture.height, pitch)];
                    self.movie
                        .read_nv12(picture, pitch, &mut nv12)
                        .map_err(video_error)?;
                    // Guest luma is tight even for odd widths; Vulkan's NV12
                    // transfer uses an even pitch for both planes.
                    if pitch != u32::from(width) {
                        let w = usize::from(width);
                        let h = usize::from(height);
                        let p = pitch as usize;
                        for row in 0..h {
                            nv12.copy_within(row * p..row * p + w, row * w);
                        }
                        nv12.copy_within(p * h.., w * h);
                        nv12.truncate(w * h + p * h.div_ceil(2));
                    }
                    self.ready.push_back(PictureOut {
                        image: Surface {
                            width,
                            height,
                            nv12,
                        },
                        pts: packet.pts_ns,
                        end: false,
                    });
                    self.produced = true;
                }
            }
            if packet.end_of_stream {
                self.ended = true;
                if let Some(last) = self.ready.back_mut().or_else(|| output.last_mut()) {
                    last.end = true;
                } else if self.produced {
                    self.trailing_eos = true;
                } else {
                    return Err(Error::Rejected(
                        "codec: AV1 end of movie without a decoded picture",
                    ));
                }
            }
        }
        Ok(output)
    }
}

fn video_error(error: String) -> Error {
    // A midstream switch cannot reconstruct AV1 references without replaying
    // compressed history. Report the actual failure rather than publish stale
    // pixels, reset the stream silently, or claim a guest fence completed.
    eprintln!("codec.av1 Vulkan Video decode failure: {error}");
    Error::Rejected("codec: Vulkan Video AV1 decode failed")
}
