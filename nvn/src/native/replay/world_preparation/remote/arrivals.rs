//! Check immutable server receipts and admit either node's real products.
use super::*;
use progress::{Kind, Node, Work};

pub(super) fn decode(
    line: &str,
    work: &mut Work<'_>,
    compiler: &mut n::Compiler,
    root: &Path,
    target: CpuPreparationTarget,
    fault_source: Option<[u8; 32]>,
) -> Result<sources::Event, Error> {
    let fields: Vec<_> = line.split('\t').collect();
    if fields.len() != 6 {
        return Err(failure("arrival must contain exactly six TSV fields"));
    }
    let number = |value: &str| {
        value
            .parse::<usize>()
            .map_err(|_| failure("invalid event sequence/index"))
    };
    if number(fields[0])? != work.remote.events {
        return Err(failure("server event sequence is not contiguous"));
    }
    let index = number(fields[1])?;
    let digest = work.expected(index, Node::Server)?;
    if fields[2] != hex(&digest) {
        return Err(failure("arrival source differs from indexed work"));
    }
    match fields[3] {
        "compute" => {
            let recipe = work.recipes.get(index);
            let (source, spec) = if let Some(recipe) = recipe {
                variants::inputs(root, recipe, target, fault_source).map_err(failure)?
            } else {
                (
                    n::Source::load_original(root, &digest).map_err(failure)?,
                    target.source_specialization(),
                )
            };
            let artifact = compiler.load_prepared(&source, &spec).map_err(failure)?
                .ok_or_else(|| failure(format!("announced prepared artifact absent for server job={index} source={}; local fallback forbidden", fields[2])))?;
            if artifact.stage != n::Stage::Compute
                || fields[4] != hex(&artifact.fingerprint)
                || fields[5] != "-"
            {
                return Err(failure("arrival stage/fingerprint/detail mismatch"));
            }
            Ok(sources::Event::Variant {
                index,
                variant: variants::product(&source, &spec, artifact),
            })
        }
        "typed" if fields[4] == "-" && fields[5] == "-" => Ok(sources::Event::Typed {
            index,
            source: digest,
        }),
        "unavailable" if fields[4] == "-" => Ok(sources::Event::Unavailable {
            index,
            source: digest,
            detail: decode_detail(fields[5])?,
        }),
        _ => Err(failure("invalid server outcome")),
    }
}

pub(super) fn admit(
    event: sources::Event,
    node: Node,
    work: &mut Work<'_>,
    driver: &mut install::Session,
    executor: &mut Executor,
) -> Result<(), Error> {
    let (index, source, kind) = match event {
        sources::Event::Variant { index, variant } => {
            work.expected(index, node)?;
            driver.submit(executor, variant)?;
            (index, None, Kind::Compute)
        }
        sources::Event::Typed { index, source } => (index, Some(source), Kind::Typed),
        sources::Event::Unavailable {
            index,
            source,
            detail,
        } => {
            eprintln!(
                "nvn: {} native archive coverage missing digest={} detail={detail}; live use remains an explicit error",
                if node == Node::Local {
                    "local"
                } else {
                    "server"
                },
                hex(&source)
            );
            (index, Some(source), Kind::Unavailable)
        }
        sources::Event::Progress(progress) => {
            work.local_jobs = progress.jobs;
            if node != Node::Local {
                return Err(failure("unexpected server progress event"));
            }
            work.local_active = progress.active;
            return Ok(());
        }
    };
    let expected = work.expected(index, node)?;
    if let Some(source) = source {
        if source != expected || index < work.recipes.len() {
            return Err(failure(
                "invalid noncompute outcome for indexed preparation job",
            ));
        }
    }
    work.record(index, node, kind);
    Ok(())
}

fn decode_detail(value: &str) -> Result<String, Error> {
    if value == "-" || value.len() % 2 != 0 {
        return Err(failure("missing/invalid unavailable diagnostic"));
    }
    let bytes: Result<Vec<_>, _> = value
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let text = std::str::from_utf8(pair).map_err(|_| failure("invalid hex diagnostic"))?;
            u8::from_str_radix(text, 16).map_err(|_| failure("invalid hex diagnostic"))
        })
        .collect();
    String::from_utf8(bytes?).map_err(|_| failure("diagnostic is not UTF-8"))
}
