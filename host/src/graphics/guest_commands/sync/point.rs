//! Reservations establish guest order without exposing an unaccepted fence.
use super::{BootFault, Issue, fault};
use std::sync::{Arc, Mutex};

#[derive(Default)]
enum Value {
    #[default]
    Unfenced,
    Fenced(Issue),
    Retired,
}

#[derive(Default)]
struct Sync {
    next: u64,
    published: u64,
    value: Value,
}

impl Sync {
    fn fence_live(&self) -> Result<(), BootFault> {
        if matches!(self.value, Value::Retired) {
            return Err(fault("NVN command fences a finalized sync"));
        }
        Ok(())
    }

    fn reserve(&mut self) -> Result<u64, BootFault> {
        self.fence_live()?;
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| fault("NVN sync order exhausted"))?;
        Ok(self.next)
    }

    fn publish(&mut self, order: u64, issue: Issue) -> Result<(), BootFault> {
        self.fence_live()?;
        // An external fence accepted while preparation ran owns its later
        // order. Earlier reserved work still binds its own Issue at GPU issue.
        if order > self.published {
            self.published = order;
            self.value = Value::Fenced(issue);
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
pub(in crate::graphics::guest_commands) struct SyncPoint(Arc<Mutex<Sync>>);

impl SyncPoint {
    pub fn issue(&self) -> Result<Option<Issue>, BootFault> {
        match &self.0.lock().map_err(|_| fault("poisoned NVN sync"))?.value {
            Value::Unfenced => Ok(None),
            Value::Fenced(issue) => Ok(Some(issue.clone())),
            Value::Retired => Err(fault("NVN command refers to a finalized sync")),
        }
    }

    pub fn fence(&self, issue: Issue) -> Result<(), BootFault> {
        let mut sync = self.0.lock().map_err(|_| fault("poisoned NVN sync"))?;
        let order = sync.reserve()?;
        sync.publish(order, issue)
    }

    pub fn retire(&self) -> Result<(), BootFault> {
        self.0.lock().map_err(|_| fault("poisoned NVN sync"))?.value = Value::Retired;
        Ok(())
    }

    pub(super) fn identity(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    pub(super) fn check_live(&self) -> Result<(), BootFault> {
        if matches!(
            self.0.lock().map_err(|_| fault("poisoned NVN sync"))?.value,
            Value::Retired
        ) {
            return Err(fault("NVN command refers to a finalized sync"));
        }
        Ok(())
    }

    pub(super) fn reserve(&self) -> Result<Reservation, BootFault> {
        let order = self
            .0
            .lock()
            .map_err(|_| fault("poisoned NVN sync"))?
            .reserve()?;
        Ok(Reservation {
            point: self.clone(),
            order,
            issue: Issue::pending(),
        })
    }
}

pub(super) struct Reservation {
    point: SyncPoint,
    order: u64,
    issue: Issue,
}

impl Reservation {
    pub(super) fn issue(&self) -> Issue {
        self.issue.clone()
    }

    pub(super) fn check(&self) -> Result<(), BootFault> {
        self.point
            .0
            .lock()
            .map_err(|_| fault("poisoned NVN sync"))?
            .fence_live()
    }

    pub(super) fn publish(&self) -> Result<Issue, BootFault> {
        self.point
            .0
            .lock()
            .map_err(|_| fault("poisoned NVN sync"))?
            .publish(self.order, self.issue.clone())?;
        Ok(self.issue.clone())
    }
}
