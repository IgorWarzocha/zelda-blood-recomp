//! One recorded prefix.
//!
//! The prefix includes a signal and stops after it. A wait or a GPU-written
//! list stops before that record. `Call` and `Jump` are rejected: event
//! scheduling needs the flat copy the front end already built.

use crate::completion::Effect;
use crate::error::Error;
use crate::image::{DeviceCaps, ImageStore, ViewRequest, ViewType, ViewUse, resolve_view};
use crate::record::Call;

use super::ReplayOp;

pub(crate) struct Prefix {
    pub(crate) calls: Vec<Call>,
    pub(crate) effects: Vec<Effect>,
    pub(crate) handle: usize,
    pub(crate) op: usize,
    pub(crate) finished: bool,
}

pub(crate) fn peek(
    handles: &[Vec<ReplayOp>],
    handle: usize,
    op: usize,
    images: &ImageStore,
    caps: &DeviceCaps,
) -> Result<Prefix, Error> {
    let (mut handle, mut op) = skip(handles, handle, op);
    let mut calls = Vec::new();
    let mut effects = Vec::new();
    while handle < handles.len() {
        if op >= handles[handle].len() {
            (handle, op) = skip(handles, handle, op);
            continue;
        }
        match handles[handle][op] {
            ReplayOp::Call | ReplayOp::Jump => return Err(Error::NotFlat),
            ReplayOp::Wait { .. } | ReplayOp::GpuWritten(_) => break,
            ReplayOp::Signal { event, mode, value } => {
                calls.push(Call::Signal { event, value });
                effects.push(Effect::Event {
                    id: event,
                    mode,
                    value,
                    producer: 0,
                });
                op += 1;
                break;
            }
            ReplayOp::Draw(n) => {
                calls.push(Call::Draw(n));
                op += 1;
            }
            ReplayOp::Dispatch { x, y, z } => {
                calls.push(Call::Dispatch { x, y, z });
                op += 1;
            }
            ReplayOp::Sample2d {
                image,
                level,
                layer,
            } => {
                calls.push(sample(images, caps, image, level, layer)?);
                op += 1;
            }
        }
    }
    (handle, op) = skip(handles, handle, op);
    Ok(Prefix {
        calls,
        effects,
        handle,
        op,
        finished: handle >= handles.len(),
    })
}

fn sample(
    images: &ImageStore,
    caps: &DeviceCaps,
    image: u64,
    level: u32,
    layer: u32,
) -> Result<Call, Error> {
    let stored = images.get(image).ok_or(Error::Missing)?;
    let request = ViewRequest {
        view_type: ViewType::D2,
        level,
        levels: None,
        layer,
        layers: None,
    };
    Ok(match resolve_view(stored, ViewUse::Sample, request, caps) {
        Some(view) => Call::Sampled(view),
        None => Call::SampleMiss { image },
    })
}

fn skip(handles: &[Vec<ReplayOp>], mut handle: usize, mut op: usize) -> (usize, usize) {
    while handle < handles.len() && op >= handles[handle].len() {
        handle += 1;
        op = 0;
    }
    (handle, op)
}
