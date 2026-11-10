//! Runtime service registration. Unsupported interfaces remain absent.

mod logging;

use crate::{Error, Request, Response, Session, SessionStore};

impl SessionStore {
    /// Call before guest entry. Audio/input register their own real backends.
    pub fn register_runtime_services(&mut self) -> Result<(), Error> {
        self.register_factory("lm", || Box::new(logging::LogService))?;
        self.register_service("prepo:u", prepo)
    }
}

fn prepo(session: &Session, rq: &Request<'_>, rs: &mut Response) -> Result<(), Error> {
    match rq.command {
        10500 => {
            rs.result = crate::system::PREPO_NETWORK_UNAVAILABLE;
            eprintln!("prepo: SendReportWithUser unavailable offline; report not collected");
            Ok(())
        }
        command => Err(Error::UnknownCommand {
            service: session.name,
            command,
        }),
    }
}
