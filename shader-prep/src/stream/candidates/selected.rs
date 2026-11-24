//! Lend proved asset candidates to the same parcel broker as original sources.
use super::super::{graphics, publication, selection};
use super::*;
use std::io::Write;

pub(in crate::stream) const MAX_PAYLOAD: usize = 4096;

impl Candidates {
    pub(in crate::stream) fn selected(
        &self,
        root: &Path,
        output: &mut dyn Write,
        compiler: &mut n::Compiler,
        first: usize,
    ) -> Result<(), Error> {
        for (offset, job) in self.jobs.iter().enumerate() {
            let index = first + offset;
            let variant = &job.variants[0];
            let source_key = hex(&variant.original);
            let head = format!(
                "\"index\":{index},\"canonical\":{},\"source\":{},\"originals\":[{}],\"profile_groups\":{:?}",
                publication::string(&hex(&job.identity)),
                publication::string(&source_key),
                job.variants
                    .iter()
                    .map(|v| publication::string(&hex(&v.original)))
                    .collect::<Vec<_>>()
                    .join(","),
                job.variants
                    .iter()
                    .flat_map(|v| v.profiles.iter().copied())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>(),
            );
            // Profile group membership is provenance; the representative is
            // already admitted under the same exact canonical executable key.
            let (selector, state) = (|| -> Result<_, Error> {
                let source = n::Source::load_original(root, &variant.original)?;
                Ok(match compiler.load_prepared(&source, &variant.spec).map_err(|e| e.to_string())? {
                Some(asset) => (
                    format!("candidate\t{source_key}"),
                    format!(
                        "\"state\":\"warm\",{}",
                        selection::product(compiler, &source, &variant.spec, &asset.fingerprint)?
                    ),
                ),
                None => {
                    let bytes = n::ColdRequest::encode(&source, &variant.spec)
                        .map_err(|e| e.to_string())?;
                    if bytes.len() > MAX_PAYLOAD {
                        return Err("asset candidate exceeds its typed vertex parcel bound".into());
                    }
                    let digest = hex(&n::preparation_digest(&bytes));
                    (
                        format!("candidate\t{source_key}\t{digest}\t{}", hex(&bytes)),
                        format!(
                            "\"state\":\"cold\",\"inputs\":[\"originals/{source_key}.source\"]"
                        ),
                    )
                }
                })
            })().unwrap_or_else(|e| (
                format!("candidate\t{source_key}"),
                format!("\"state\":\"unavailable\",\"detail\":{}", publication::string(&e)),
            ));
            publication::write(
                output,
                &format!(
                    "{{{head},\"request\":{},{state}}}",
                    publication::string(&selector)
                ),
            )?;
        }
        Ok(())
    }
}

pub(in crate::stream) fn compile(
    root: &Path,
    original: &str,
    request_digest: &str,
    payload: &str,
    canonical: [u8; 32],
    target: CpuPreparationTarget,
    device: graphics::Device,
    compiler: &mut n::Compiler,
    cancel: &AtomicBool,
) -> Result<String, Error> {
    if payload.len() > 2 * MAX_PAYLOAD || !payload.is_ascii() || payload.len() % 2 != 0 {
        return Err("invalid asset candidate parcel extent".into());
    }
    let bytes = (0..payload.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&payload[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "invalid asset candidate parcel bytes")?;
    let declaration = n::ColdRequest::decode(&bytes, &selection::decode(request_digest)?)?;
    let source = n::Source::load_original(root, &selection::decode(original)?)?;
    if !declaration.matches_source(&source)
        || source.info().map_err(|e| e.to_string())?.stage != n::Stage::Vertex
        || !declaration.specialization.images.is_empty()
        || declaration.specialization.fault_capture
        || n::compilation_identity(&source, &declaration.specialization)
            .map_err(|e| e.to_string())?
            != canonical
    {
        return Err("typed asset parcel differs from its vertex owner".into());
    }
    let spec = target.project_native(&source, declaration.specialization, device.0[0], device.1)?;
    if n::compilation_identity(&source, &spec).map_err(|e| e.to_string())? != canonical {
        return Err("typed asset parcel differs from the captured device projection".into());
    }
    isolated::asset_candidate(source.fork_inputs(), &spec, target, compiler, cancel)?;
    let artifact = compiler
        .load_prepared(&source, &spec)
        .map_err(|e| e.to_string())?
        .ok_or("asset candidate did not publish an ordinary checked artifact")?;
    selection::product(compiler, &source, &spec, &artifact.fingerprint)
        .map(|product| format!("\"state\":\"ready\",{product}"))
}
