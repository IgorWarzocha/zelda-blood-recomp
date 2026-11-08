//! Command recorder ring.
//!
//! The submitting thread queues packets for the live command buffer. A call on
//! any other buffer drains that queue and runs at once. A packet that would
//! wrap is preceded by a pad. `end_command_buffer` puts the end on the ring
//! when this buffer is the one the recorder owns.

use std::collections::VecDeque;

use crate::error::Error;
use crate::image::ResolvedView;

/// Words in the production ring. Tests use a smaller capacity with the same rule.
pub const RING_WORDS: u64 = 1 << 21;

#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    Draw(u32),
    Dispatch { x: u32, y: u32, z: u32 },
    Signal { event: u64, value: u32 },
    Sampled(ResolvedView),
    SampleMiss { image: u64 },
    Words(Vec<u32>),
    End { crumb: u32 },
    Crumb(u32),
    Marker(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Place {
    Recorder,
    Caller,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Executed {
    pub call: Call,
    pub place: Place,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndOwner {
    Recorder,
    Caller,
}

#[derive(Debug)]
enum Body {
    Pad,
    Call(Call),
}

#[derive(Debug)]
struct Packet {
    words: u64,
    body: Body,
}

#[derive(Debug)]
pub struct Recorder {
    capacity: u64,
    put_h: u64,
    head: u64,
    tail: u64,
    live: Option<u64>,
    next_cb: u64,
    packets: VecDeque<Packet>,
    executed: Vec<Executed>,
    pads: u64,
    pad_words: u64,
    recorder_ends: bool,
}

impl Recorder {
    pub fn new() -> Self {
        Self::with_capacity(RING_WORDS)
    }

    pub fn with_capacity(capacity: u64) -> Self {
        Self {
            capacity,
            put_h: 0,
            head: 0,
            tail: 0,
            live: None,
            next_cb: 0,
            packets: VecDeque::new(),
            executed: Vec::new(),
            pads: 0,
            pad_words: 0,
            recorder_ends: true,
        }
    }

    pub fn set_recorder_ends(&mut self, enabled: bool) {
        self.recorder_ends = enabled;
    }

    pub fn executed(&self) -> &[Executed] {
        &self.executed
    }

    pub fn pads(&self) -> u64 {
        self.pads
    }

    pub fn pad_words(&self) -> u64 {
        self.pad_words
    }

    pub fn begin(&mut self) -> Result<u64, Error> {
        if self.live.is_some() {
            return Err(Error::Phase);
        }
        self.next_cb += 1;
        self.live = Some(self.next_cb);
        Ok(self.next_cb)
    }

    pub fn record(&mut self, cb: u64, call: Call) -> Result<(), Error> {
        self.record_sized(cb, call, 1)
    }

    pub fn record_sized(&mut self, cb: u64, call: Call, arg_words: u64) -> Result<(), Error> {
        if self.live == Some(cb) {
            self.enqueue(call, arg_words)
        } else {
            self.drain()?;
            self.executed.push(Executed {
                call,
                place: Place::Caller,
            });
            Ok(())
        }
    }

    pub fn end(&mut self) -> Result<(), Error> {
        self.drain()?;
        self.live = None;
        Ok(())
    }

    /// End `cb`. The recorder writes the end when it owns that buffer.
    pub fn end_command_buffer(&mut self, cb: u64, crumb: u32) -> Result<EndOwner, Error> {
        if self.live == Some(cb) && self.recorder_ends {
            self.enqueue(Call::End { crumb }, 2)?;
            self.drain()?;
            self.live = None;
            return Ok(EndOwner::Recorder);
        }
        self.drain()?;
        self.live = None;
        if crumb != 0 {
            self.executed.push(Executed {
                call: Call::Crumb(crumb),
                place: Place::Caller,
            });
        }
        Ok(EndOwner::Caller)
    }

    fn enqueue(&mut self, call: Call, arg_words: u64) -> Result<(), Error> {
        let words = 1 + arg_words;
        if self.capacity < 4 || words > self.capacity / 4 {
            return Err(Error::PacketTooLarge);
        }
        let pos = self.put_h % self.capacity;
        if pos + words > self.capacity {
            let pad = self.capacity - pos;
            self.wait_space(pad)?;
            self.packets.push_back(Packet {
                words: pad,
                body: Body::Pad,
            });
            self.put_h += pad;
        }
        self.wait_space(words)?;
        self.packets.push_back(Packet {
            words,
            body: Body::Call(call),
        });
        self.put_h += words;
        self.head = self.put_h;
        Ok(())
    }

    fn wait_space(&self, need: u64) -> Result<(), Error> {
        if self.put_h + need - self.tail <= self.capacity {
            Ok(())
        } else {
            Err(Error::RingFull)
        }
    }

    fn drain(&mut self) -> Result<(), Error> {
        self.head = self.put_h;
        while self.tail != self.head {
            let Some(packet) = self.packets.pop_front() else {
                return Err(Error::Phase);
            };
            self.tail += packet.words;
            self.consume(packet.body, packet.words);
        }
        Ok(())
    }

    fn consume(&mut self, body: Body, words: u64) {
        match body {
            Body::Pad => {
                self.pads += 1;
                self.pad_words += words;
            }
            Body::Call(Call::End { crumb }) => {
                if crumb != 0 {
                    self.executed.push(Executed {
                        call: Call::Crumb(crumb),
                        place: Place::Recorder,
                    });
                }
                self.executed.push(Executed {
                    call: Call::End { crumb: 0 },
                    place: Place::Recorder,
                });
            }
            Body::Call(call) => self.executed.push(Executed {
                call,
                place: Place::Recorder,
            }),
        }
    }
}

impl Default for Recorder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "record_test.rs"]
mod tests;
