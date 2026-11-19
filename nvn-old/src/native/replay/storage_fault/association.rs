//! Physical association evidence shares the existing completion ticket.
use super::Error;

pub(super) fn enabled() -> Result<bool, Error> {
    static ENABLED: std::sync::OnceLock<Result<bool, &'static str>> = std::sync::OnceLock::new();
    (*ENABLED.get_or_init(|| match std::env::var("ZELDA_NATIVE_READBACK_EVIDENCE") {
        Err(std::env::VarError::NotPresent) => Ok(false),
        Ok(value) if value == "0" => Ok(false),
        Ok(value) if value == "1" => {
            eprintln!("nvn: native fault readback association evidence enabled; immutable cookie hints and one transfer marker share the existing ticket/readback/wait");
            Ok(true)
        }
        _ => Err("ZELDA_NATIVE_READBACK_EVIDENCE must be 0 or 1"),
    }))
    .map_err(|error| Error::Unsupported(error.into()))
}

pub(super) fn validate(
    ticket: &vk::BufferReadbackTicket,
    completed: &vk::Completed,
    required: bool,
    result: Result<(), Error>,
) -> Result<(), Error> {
    if !required {
        return result;
    }
    match (result, ticket.evidence(completed)) {
        (Err(error), Ok(evidence)) => Err(error.context(format!(
            "immutable_readback_association={evidence:#x?}"
        ))),
        (Err(error), Err(evidence_error)) => Err(error.context(format!(
            "readback association evidence INCOMPLETE: {evidence_error:?}"
        ))),
        (Ok(()), Ok(Some(evidence))) => {
            if evidence.marker_observed != Some(evidence.marker_expected) {
                return Err(Error::Unsupported(format!(
                    "native fault readback transfer marker mismatch; immutable_readback_association={evidence:#x?}; command outputs/completion not published"
                )));
            }
            if evidence.sources.iter().any(|source| {
                source.cookie.as_ref().is_some_and(|cookie| {
                    cookie.observed.is_some_and(|value| value != cookie.expected)
                })
            }) {
                return Err(Error::Unsupported(format!(
                    "native immutable source cookie did not match at readback recording; immutable_readback_association={evidence:#x?}; command outputs/completion not published"
                )));
            }
            Ok(())
        }
        (Ok(()), Ok(None)) => Err(Error::Unsupported(
            "required native fault readback association is absent; command outputs/completion not published".into(),
        )),
        (Ok(()), Err(error)) => Err(Error::Renderer(error)
            .context("native fault readback association could not be validated")),
    }
}
