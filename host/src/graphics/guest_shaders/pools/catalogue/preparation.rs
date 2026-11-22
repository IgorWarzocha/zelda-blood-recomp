//! Compact slot receipts already own their texture incarnation and view bytes.
//! Only pure view metadata crosses to native workers; slot selection and
//! descriptor witnesses remain with the admitted book on the calling thread.
use super::*;

pub(super) fn prepare(
    rows: &Arc<Vec<(u32, DescriptorTexture)>>,
    request: ViewRequest,
    records: &nvn::RecordingPool,
) -> Result<(), BootFault> {
    const MIN_PARALLEL_ROWS: usize = 512;
    if rows.len() < MIN_PARALLEL_ROWS || request == ViewRequest::Storage {
        return Ok(());
    }
    let array = request == ViewRequest::SampledArray2D;
    let cold: Vec<_> = rows
        .iter()
        .enumerate()
        .filter(|(_, (_, texture))| !texture.sampled_ready(array))
        .map(|(index, _)| index)
        .collect();
    if cold.len() < MIN_PARALLEL_ROWS {
        return Ok(());
    }
    let rows = rows.clone();
    let role = if request == ViewRequest::SampledArray2D {
        "sampled-array-catalogue"
    } else {
        "sampled-catalogue"
    };
    let prepared = records
        .map_owned(role, cold, 256, move |index| {
            checked_image(&rows[index].1, request).map(|_| ())
        })
        .map_err(fault)?;
    // Workers populate only the original slot cells. Aliased slots may share
    // those cells, without acquiring bytes or changing their qualification. Consume
    // results in ascending slot order, matching the original first failure.
    prepared.into_iter().collect()
}
