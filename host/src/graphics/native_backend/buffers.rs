//! Buffer wrappers mutate their original directory, independently of queue issue.
use super::{Deferred, Owners, admit};
use crate::{active, fault::BootFault};

pub(super) fn invoke(
    cpu: &mut cpu::Cpu,
    owners: &Owners,
    name: &str,
    can_retry: bool,
) -> Result<Option<Deferred>, BootFault> {
    crate::native_threads::with_host_owners(cpu, |cpu| {
        // Pool retirement/remapping retains the original writer. Keep this short
        // read lease through the wrapper transaction, including owner acquisition.
        // A contended writer or directory releases the original vCPU grant.
        let _metadata = match owners.metadata.try_read()? {
            Some(read) => read,
            None => {
                let workers = active::with_rest(|rest| rest.workers.clone());
                workers.wait_host_once(cpu, || owners.metadata.read())?
            }
        };
        admit(
            cpu,
            owners.buffers.owner(),
            "NVN buffer directory",
            can_retry,
            |directory, call| owners.buffers.invoke(directory, call, name),
        )
    })
}
