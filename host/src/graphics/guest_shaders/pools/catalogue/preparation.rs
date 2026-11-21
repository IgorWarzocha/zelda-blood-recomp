//! Typed catalogue rows already own their texture incarnation and view bytes.
//! Only pure view metadata crosses to native workers; slot selection and
//! descriptor witnesses remain with the admitted book on the calling thread.
use super::*;

pub(super) fn prepare(
    rows: &Arc<BTreeMap<u32, Row>>,
    request: ViewRequest,
    records: &nvn::RecordingPool,
) -> Result<(), BootFault> {
    const MIN_PARALLEL_ROWS: usize = 512;
    if rows.len() < MIN_PARALLEL_ROWS || request == ViewRequest::Storage {
        return Ok(());
    }
    let cold: Vec<_> = rows
        .iter()
        .filter(|(_, row)| match request {
            ViewRequest::Sampled => row.sampled.get().is_none(),
            ViewRequest::SampledArray2D => row.sampled_array.get().is_none(),
            ViewRequest::Storage => false,
        })
        .map(|(&id, _)| id)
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
        .map_owned(role, cold, 256, move |id| {
            rows[&id].view(request).map(|_| ())
        })
        .map_err(fault)?;
    // Workers visit disjoint rows and retain the same OnceLocks. Consume
    // results in ascending slot order, matching the original first failure.
    prepared.into_iter().collect()
}
