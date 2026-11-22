use audio::codec::{Kind, NOT_READY, Packet, Registry};
use std::time::Instant;

use super::video::{arg, blocking, fault, read, result, run, state, write};
use super::video_audit::{self, CodecObservation, Phase};
use super::video_events::{event_for, signal, wake_ready};

pub(super) extern "C" fn video_initialize(cpu: *mut cpu::Cpu) {
    run(cpu, |_| {
        state(|state| {
            state.initialized = true;
            Ok(0)
        })
    });
}

pub(super) extern "C" fn video_finalize(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        blocking(cpu, || {
            state(|state| {
                state.decoders = Registry::new();
                for movie in state.movies.values_mut() {
                    movie.transition(player::MovieState::Closed);
                }
                state.movies.clear();
                state.pictures.clear();
                state.waiters.clear();
                state.initialized = false;
                Ok(0)
            })
        })
    });
}

pub(super) extern "C" fn initialize_av1(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        if arg(cpu, 9)? as u32 != 1 {
            return Err(fault(
                "codec: unsupported AV1 output mode (requires NV12 buffer mode)",
            ));
        }
        let (key, width, height) = (cpu.x[0], cpu.x[4] as u16, cpu.x[5] as u16);
        blocking(cpu, || {
            state(|state| {
                if !state.initialized {
                    return Err(fault("codec: InitializeAv1Decoder before video Initialize"));
                }
                state
                    .decoders
                    .initialize(key, Kind::Av1, width, height)
                    .map_err(fault)?;
                if let Some(movie) = state.movies.get_mut(&key) {
                    movie.transition(player::MovieState::Closed);
                }
                state
                    .movies
                    .insert(key, super::video_lifecycle::Movie::new());
                state.pictures.remove(&key);
                let token = state.decoders.get(key).map_err(fault)?.fence(0);
                state
                    .waiters
                    .retain(|pending, _| pending & 0xffffff00 != token & 0xffffff00);
                Ok(0)
            })
        })
    });
}

pub(super) extern "C" fn finalize(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let key = cpu.x[0];
        blocking(cpu, || {
            state(|state| {
                let index = state
                    .decoders
                    .decoders
                    .iter()
                    .position(|decoder| decoder.as_ref().is_some_and(|decoder| decoder.key == key))
                    .ok_or_else(|| fault("codec: unknown decoder"))?;
                state
                    .waiters
                    .retain(|token, _| ((token >> 8) & 0xff) as usize != index);
                state.decoders.finalize(key).map_err(fault)?;
                state.movie_mut(key)?.transition(player::MovieState::Closed);
                state.movies.remove(&key);
                state.pictures.remove(&key);
                Ok(0)
            })
        })
    });
}

pub(super) extern "C" fn flush(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let key = cpu.x[0];
        blocking(cpu, || {
            state(|state| {
                // Completed pictures and their fences survive flush until the guest releases them.
                let decoder = state.decoders.get_mut(key).map_err(fault)?;
                let flushed = decoder.flush();
                let retained_eos = decoder
                    .slots
                    .iter()
                    .filter(|slot| {
                        slot.end_of_stream && slot.state == audio::codec::SlotState::Filled
                    })
                    .map(|slot| slot.sequence)
                    .collect();
                if flushed.is_ok() {
                    state.movie_mut(key)?.reset(retained_eos);
                }
                result(flushed)
            })
        })
    });
}

pub(super) extern "C" fn start(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        state(|state| {
            state.decoders.get(cpu.x[0]).map_err(fault)?;
            state.movie_mut(cpu.x[0])?.start();
            Ok(0)
        })
    });
}

pub(super) extern "C" fn stop(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        state(|state| {
            state.decoders.get(cpu.x[0]).map_err(fault)?;
            state
                .movie_mut(cpu.x[0])?
                .transition(player::MovieState::Stopped);
            Ok(0)
        })
    });
}

pub(super) extern "C" fn register(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        state(|state| {
            if !state.pools.contains(&cpu.x[2]) {
                return Err(fault("codec: register uses an uninitialized image pool"));
            }
            let decoder = state.decoders.get_mut(cpu.x[0]).map_err(fault)?;
            decoder.register(cpu.x[1] as u32, cpu.x[2]).map_err(fault)?;
            state.waiters.remove(&decoder.fence(cpu.x[1] as u32));
            Ok(0)
        })
    });
}

pub(super) extern "C" fn ready(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let key = cpu.x[0];
        let ready = state(|state| {
            state
                .decoders
                .get(key)
                .map(|decoder| decoder.can_submit())
                .map_err(fault)
        })?;
        let (address, event) = event_for(cpu, key)?;
        if ready {
            signal(event)?;
        }
        Ok(address)
    });
}

pub(super) extern "C" fn submit(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let _trace = platform::frame_trace::Span::begin(
            "video_submit",
            format_args!(
                "decoder={} bytes={} pts_ns={}",
                cpu.x[1], cpu.x[3], cpu.x[4] as i64
            ),
        );
        let (out, key, address, size, pts, end) = (
            cpu.x[0],
            cpu.x[1],
            cpu.x[2],
            cpu.x[3],
            cpu.x[4] as i64,
            cpu.x[5] & 1 != 0,
        );
        let size = usize::try_from(size).map_err(|_| fault("codec: packet size overflows host"))?;
        if size > 64 * 1024 * 1024 {
            return Err(fault("codec: packet exceeds 64 MiB limit"));
        }
        let data = if size != 0 {
            read(address, size, cpu)?
        } else {
            Vec::new()
        };
        let audit = state(|state| Ok(state.audit.clone()))?;
        let sample = video_audit::begin(&audit, Phase::Submit, key)?;
        let attempt = |packet: Packet, allow_wait: bool| {
            state(|state| {
                let decoder = state.decoders.get_mut(key).map_err(fault)?;
                if !allow_wait && !decoder.can_submit_without_wait() {
                    return Ok(Err(packet));
                }
                // Packet guest-memory read and state/scheduler waits are outside this interval.
                let timing = sample.map(|_| Instant::now());
                let trace = platform::frame_trace::Span::begin(
                    "video_decode_submit",
                    format_args!("decoder={key} bytes={size} pts_ns={pts}"),
                );
                let submitted = decoder.submit(packet);
                drop(trace);
                let observation =
                    timing.map(|started| (started.elapsed(), CodecObservation::new(decoder, None)));
                let sequence = decoder.sequence();
                if submitted.is_ok() && (size != 0 || end) {
                    state.movie_mut(key)?.submitted(end);
                }
                Ok(Ok((submitted, sequence, wake_ready(state), observation)))
            })
        };
        let packet = Packet {
            pts_ns: pts,
            end_of_stream: end,
            data,
        };
        let (submitted, sequence, wakes, observation) = match attempt(packet, false)? {
            Ok(ready) => ready,
            Err(packet) => blocking(cpu, || {
                attempt(packet, true)?.map_err(|_| fault("codec: blocking submit did not run"))
            })?,
        };
        if let (Some(audit), Some(sample), Some((elapsed, observation))) =
            (&audit, sample, observation)
        {
            video_audit::lock(audit)?.codec(
                Phase::Submit,
                sample,
                elapsed,
                &observation,
                Some((size, pts, end)),
                &submitted,
            )?;
        }
        platform::frame_trace::event(
            "video_submit_result",
            format_args!("decoder={key} sequence={sequence} result={submitted:?}"),
        );
        let code = result(submitted)?;
        if code == 0 && out != 0 {
            write(out, &u64::from(sequence).to_le_bytes(), cpu)?;
        }
        for event in wakes {
            signal(event)?;
        }
        Ok(code)
    });
}

pub(super) extern "C" fn acquire(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let _trace = platform::frame_trace::Span::begin(
            "video_acquire",
            format_args!("decoder={}", cpu.x[2]),
        );
        let (out, fence, key) = (cpu.x[0], cpu.x[1], cpu.x[2]);
        let audit = state(|state| Ok(state.audit.clone()))?;
        let sample = video_audit::begin(&audit, Phase::Acquire, key)?;
        let attempt = |allow_wait: bool| {
            state(|state| {
                let decoder = state.decoders.get_mut(key).map_err(fault)?;
                let timing = sample.map(|_| Instant::now());
                let trace = platform::frame_trace::Span::begin(
                    "video_decoder_acquire",
                    format_args!("decoder={key}"),
                );
                let acquired = if allow_wait {
                    decoder.acquire()
                } else {
                    let Some(acquired) = decoder.try_acquire() else {
                        return Ok(None);
                    };
                    acquired
                };
                drop(trace);
                let observation = timing.map(|started| {
                    (
                        started.elapsed(),
                        CodecObservation::new(decoder, acquired.as_ref().ok().copied()),
                    )
                });
                let acquired = acquired.map(|index| (index, decoder.fence(index)));
                if let Ok((_, token)) = acquired {
                    state.waiters.remove(&token);
                }
                Ok(Some((acquired, wake_ready(state), observation)))
            })
        };
        let (acquired, wakes, observation) = match attempt(false)? {
            Some(ready) => ready,
            None => blocking(cpu, || {
                attempt(true)?.ok_or_else(|| fault("codec: blocking acquire did not run"))
            })?,
        };
        if let (Some(audit), Some(sample), Some((elapsed, observation))) =
            (&audit, sample, observation)
        {
            let result = acquired
                .as_ref()
                .map(|(index, _)| *index)
                .map_err(Clone::clone);
            video_audit::lock(audit)?.codec(
                Phase::Acquire,
                sample,
                elapsed,
                &observation,
                None,
                &result,
            )?;
        }
        platform::frame_trace::event(
            "video_acquire_result",
            format_args!("decoder={key} result={acquired:?}"),
        );
        let (index, token) = match acquired {
            Ok(value) => value,
            Err(audio::Error::NotReady) => return Ok(u64::from(NOT_READY)),
            Err(error) => return Err(fault(error)),
        };
        write(out, &index.to_le_bytes(), cpu)?;
        if fence != 0 {
            write(fence, &token.to_le_bytes(), cpu)?;
        }
        for event in wakes {
            signal(event)?;
        }
        let (_, ready) = event_for(cpu, key)?;
        signal(ready)?;
        Ok(0)
    });
}

pub(super) extern "C" fn release(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        state(|state| {
            let key = cpu.x[0];
            let index = cpu.x[1] as u32;
            let decoder = state.decoders.get_mut(key).map_err(fault)?;
            let terminal = decoder.slots.get(index as usize).map(|slot| {
                (
                    slot.sequence,
                    slot.end_of_stream && slot.state == audio::codec::SlotState::Filled,
                )
            });
            let released = decoder.release(index);
            if released.is_ok() {
                if let Some((sequence, terminal)) = terminal {
                    state.movie_mut(key)?.released(sequence, terminal);
                }
            }
            result(released)
        })
    });
}
