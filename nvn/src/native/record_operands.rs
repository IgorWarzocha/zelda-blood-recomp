//! One scalar validation plan for CPU admission and actual record capture.
use super::Error;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    State,
    Buffers,
    Push,
    Handles,
    Uniform { destination: u64 },
}

#[derive(Clone, Copy)]
pub(super) struct Plan {
    pub kind: Kind,
    /// Some zero-length reads are part of the existing memory/error boundary.
    /// Admission ignores their empty span; capture still executes that read.
    pub source: Option<(u64, usize)>,
}

pub(super) fn prepare(name: &str, x: &[u64; 32]) -> Result<Option<Plan>, Error> {
    let state = |source| {
        Some(Plan {
            kind: Kind::State,
            source,
        })
    };
    let plan = match name {
        "nvnCommandBufferBindBlendState" | "nvnCommandBufferBindDepthStencilState" => {
            state(Some((x[1], 8)))
        }
        "nvnCommandBufferBindColorState"
        | "nvnCommandBufferBindChannelMaskState"
        | "nvnCommandBufferBindPolygonState" => state(Some((x[1], 4))),
        "nvnCommandBufferBindMultisampleState" => state(Some((x[1], 10))),
        "nvnCommandBufferBindVertexAttribState" => state(Some((x[2], count(x[1], 16)? * 4))),
        "nvnCommandBufferBindVertexStreamState" => state(Some((x[2], count(x[1], 16)? * 8))),
        "nvnCommandBufferBindVertexBuffer" | "nvnCommandBufferBindVertexBuffers" => {
            let first = count(x[1], 16)?;
            let multiple = name.ends_with("Buffers");
            let n = if multiple { count(x[2], 16)? } else { 1 };
            if first + n > 16 {
                return Err(Error::Argument);
            }
            state(multiple.then_some((x[3], n * 16)))
        }
        "nvnCommandBufferClearColor" => state(Some((x[2], 16))),
        "nvnCommandBufferSetBlendColor" => state(Some((x[1], 16))),
        "nvnCommandBufferBindUniformBuffers"
        | "nvnCommandBufferBindStorageBuffers"
        | "nvnCommandBufferBindUniformBuffersDeferred"
        | "nvnCommandBufferBindStorageBuffersDeferred" => {
            let n = usize::try_from(x[3] as i32).map_err(|_| Error::Argument)?;
            let first = usize::try_from(x[2] as i32).map_err(|_| Error::Argument)?;
            let limit = if name.contains("Uniform") { 18 } else { 16 };
            if x[1] > 7 || first.checked_add(n).is_none_or(|end| end > limit) {
                return Err(Error::Argument);
            }
            Some(Plan {
                kind: Kind::Buffers,
                source: (n != 0).then_some((x[4], n * 16)),
            })
        }
        "nvnCommandBufferPushComputeConstants"
        | "nvnCommandBufferPushGraphicsConstants"
        | "nvnCommandBufferPushComputeConstantsDeferred"
        | "nvnCommandBufferPushGraphicsConstantsDeferred" => Some(Plan {
            kind: Kind::Push,
            source: (!name.ends_with("Deferred"))
                .then_some((x[4], (x[3] as u32).min(256) as usize)),
        }),
        "nvnCommandBufferBindTextures"
        | "nvnCommandBufferBindImages"
        | "nvnCommandBufferBindSeparateTextures"
        | "nvnCommandBufferBindSeparateSamplers"
        | "nvnCommandBufferBindTexturesDeferred"
        | "nvnCommandBufferBindImagesDeferred"
        | "nvnCommandBufferBindSeparateTexturesDeferred"
        | "nvnCommandBufferBindSeparateSamplersDeferred" => {
            let n = count(x[3], 32)?;
            Some(Plan {
                kind: Kind::Handles,
                source: (n != 0).then_some((x[4], n * 8)),
            })
        }
        "nvnCommandBufferUpdateUniformBuffer" => {
            let size = usize::try_from(x[4]).map_err(|_| Error::Argument)?;
            if size > 16 << 20 || x[3].checked_add(x[4]).is_none_or(|end| end > x[2]) {
                return Err(Error::Argument);
            }
            let destination = x[1].checked_add(x[3]).ok_or(Error::Argument)?;
            Some(Plan {
                kind: Kind::Uniform { destination },
                source: (size != 0).then_some((x[5], size)),
            })
        }
        _ => None,
    };
    Ok(plan)
}

fn count(raw: u64, limit: usize) -> Result<usize, Error> {
    usize::try_from(raw as i32)
        .ok()
        .filter(|&n| n <= limit)
        .ok_or(Error::Argument)
}
