//! Physical ownership of a producer's immutable packed bytes.
use crate::{
    Error,
    allocation::{Buffer, Span},
    context::Context,
    tiling::capture,
    upload_arena::Uploads,
};
use std::{mem::MaybeUninit, sync::Arc};

pub(super) const IDLE_CAPTURES: u64 = 16 << 20;

pub(super) enum Input<'a> {
    Cpu(&'a [u8]),
    Captured(&'a Arc<capture::Packed>),
}

pub(super) enum Source {
    Copied(Span),
    Captured(Arc<capture::Packed>),
}

impl Input<'_> {
    pub(super) fn bytes(&self) -> usize {
        match self {
            Self::Cpu(bytes) => bytes.len(),
            Self::Captured(input) => input.bytes().len(),
        }
    }

    pub(super) fn source(
        self,
        ctx: &Arc<Context>,
        uploads: &Uploads,
    ) -> Result<(Source, &'static str), Error> {
        match self {
            Self::Cpu(bytes) => Ok((Source::Copied(copy(ctx, uploads, bytes)?), "copied")),
            Self::Captured(input) => Ok((Source::Captured(input.clone()), "mapped")),
        }
    }
}

impl Source {
    pub(super) fn span(&self) -> &Span {
        match self {
            Self::Copied(span) => span,
            Self::Captured(input) => input.span(),
        }
    }
}

fn copy(ctx: &Arc<Context>, uploads: &Uploads, bytes: &[u8]) -> Result<Span, Error> {
    let padded = bytes.len().next_multiple_of(4);
    let fill = |out: &mut [MaybeUninit<u8>]| {
        let (data, tail) = out.split_at_mut(bytes.len());
        data.write_copy_of_slice(bytes);
        // The shader's final word is initialized in full.
        tail.write_copy_of_slice(&[0; 3][..tail.len()]);
    };
    if padded as u64 <= IDLE_CAPTURES {
        return uploads.fill(
            ctx,
            padded,
            |e| e,
            |out| {
                fill(out);
                Ok(unsafe { out.assume_init_ref() })
            },
        );
    }
    // The arena's current page survives its last job. Large one-shot copies
    // instead own their backing only through physical producer completion.
    let mut buffer = Buffer::new(ctx, padded as u64, true)?;
    if !Buffer::fill_new(&mut buffer, |out| {
        fill(out);
        Ok(())
    })? {
        return Err(Error::Invalid("private texture copy is not mapped"));
    }
    Ok(Span {
        buffer,
        offset: 0,
        len: padded as u64,
    })
}
