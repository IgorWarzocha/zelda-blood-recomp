//! Stateful services share the transport's session/domain lifetime and kernel memory.

use crate::{Buffer, Error, Handle, Request, Response, ServiceName, SessionStore};
use kernel::Kernel;

pub trait Service: std::fmt::Debug + Send {
    fn dispatch(
        &mut self,
        request: &Request<'_>,
        response: &mut Response,
        context: &mut ServiceContext<'_>,
    ) -> Result<(), Error>;
}

pub type ServiceFactory = std::sync::Arc<dyn Fn() -> Box<dyn Service> + Send + Sync>;

pub struct ServiceContext<'a> {
    pub(crate) store: &'a mut SessionStore,
    pub kernel: &'a mut Kernel,
}

impl ServiceContext<'_> {
    pub fn export(
        &mut self,
        name: &'static str,
        object: Box<dyn Service>,
    ) -> Result<Handle, Error> {
        self.store.session_new_service(name, object, self.kernel)
    }

    /// Copy a bounded descriptor, never exposing a guest pointer as a host slice.
    pub fn read_buffer(&self, buffer: Buffer, limit: usize) -> Result<Vec<u8>, Error> {
        let size = usize::try_from(buffer.size).map_err(|_| Error::ResourceLimit)?;
        if size > limit || buffer.addr.checked_add(buffer.size).is_none() {
            return Err(Error::Malformed("service input buffer exceeds limit"));
        }
        self.kernel
            .read_bytes(buffer.addr, size)
            .map_err(Error::Kernel)
    }

    pub fn write_buffer(&mut self, buffer: Buffer, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() as u64 > buffer.size || buffer.addr.checked_add(buffer.size).is_none() {
            return Err(Error::Malformed("service output buffer too small"));
        }
        self.kernel
            .write_bytes(buffer.addr, bytes)
            .map_err(Error::Kernel)
    }
}

impl SessionStore {
    pub fn register_factory(
        &mut self,
        name: &'static str,
        factory: impl Fn() -> Box<dyn Service> + Send + Sync + 'static,
    ) -> Result<(), Error> {
        let parsed = ServiceName::parse(name)?;
        self.factories.insert(
            parsed.as_bytes().to_vec(),
            (name, std::sync::Arc::new(factory)),
        );
        Ok(())
    }

    pub fn session_new_service(
        &mut self,
        name: &'static str,
        object: Box<dyn Service>,
        kernel: &mut Kernel,
    ) -> Result<Handle, Error> {
        let handle = self.session_new(name, crate::session::unsupported, kernel)?;
        let id = self.resolve(handle, kernel)?;
        self.objects.insert(id, object);
        Ok(handle)
    }
}
