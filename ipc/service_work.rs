//! Owned service work that neither borrows Kernel nor dereferences guest RAM.
use crate::{Buffer, Error, Response};
use kernel::Kernel;

pub trait ServiceWork: Send {
    fn execute(self: Box<Self>) -> Result<ServiceOutput, Error>;
}

/// Guest writes remain deferred until the transport reacquires Kernel.
pub struct ServiceOutput {
    response: Response,
    writes: Vec<(Buffer, Vec<u8>)>,
}

impl ServiceOutput {
    pub fn new(response: Response) -> Self {
        Self {
            response,
            writes: Vec::new(),
        }
    }

    pub fn write(mut self, buffer: Buffer, bytes: Vec<u8>) -> Self {
        self.writes.push((buffer, bytes));
        self
    }

    pub(crate) fn publish(self, kernel: &mut Kernel, response: &mut Response) -> Result<(), Error> {
        for (buffer, bytes) in self.writes {
            crate::service::write_buffer(kernel, buffer, &bytes)?;
        }
        *response = self.response;
        Ok(())
    }
}
