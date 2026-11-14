use crate::deferred::{ReplyMode, SyncWork, command_error};
use crate::{
    DOMAIN_OBJECTS, Error, Handle, HipcKind, IPC_MSG_BYTES, Request, Response, ResultCode,
    ServiceName, SessionStore, SyncStep, encode_response, parse_message, read_arg,
};
use kernel::{Handle as KHandle, Kernel};

impl SessionStore {
    /// Transport result is the SVC result; service results are encoded in-place.
    /// Host-side unsupported/malformed errors are never turned into success.
    /// This serialized adapter executes prepared work inline. Concurrent native
    /// callers use begin_sync/finish_sync so service waits release process locks.
    pub fn send_sync(
        &mut self,
        handle: Handle,
        message: &mut [u8; IPC_MSG_BYTES],
        kernel: &mut Kernel,
    ) -> Result<ResultCode, Error> {
        match self.begin_sync(handle, message, kernel)? {
            SyncStep::Complete(result) => Ok(result),
            SyncStep::Work(work) => self.finish_sync(work.execute(), message, kernel),
            SyncStep::Wait(_) => Err(Error::Fatal(
                "serialized IPC entry cannot wait for a loaned service",
            )),
        }
    }

    /// Admit one exact request. Run Work and Wait outside both process locks,
    /// then finish the work or retry admission with the original message.
    pub fn begin_sync(
        &mut self,
        handle: Handle,
        message: &mut [u8; IPC_MSG_BYTES],
        kernel: &mut Kernel,
    ) -> Result<SyncStep, Error> {
        self.drain_closed(kernel);
        let id = match self.resolve(handle, kernel) {
            Ok(id) => id,
            Err(Error::BadHandle) => {
                eprintln!("ipc: invalid session handle {:#x}", handle.0);
                return Ok(SyncStep::Complete(ResultCode::BAD_HANDLE));
            }
            Err(error) => return Err(error),
        };
        if let Some(wait) = self.pending_sync(id) {
            return Ok(SyncStep::Wait(wait));
        }
        let frame = parse_message(message, self.sessions[&id].domain.is_some())?;
        let rq = &frame.request;
        let copies = &rq.copy.handles[..rq.copy.len as usize];
        for (i, handle) in rq.move_handles.handles[..rq.move_handles.len as usize]
            .iter()
            .enumerate()
        {
            if copies.contains(handle) || rq.move_handles.handles[..i].contains(handle) {
                return Err(Error::Malformed("duplicate moved handle"));
            }
        }
        for (kind, handles) in [("copy", &rq.copy), ("move", &rq.move_handles)] {
            for handle in &handles.handles[..handles.len as usize] {
                // Services run in this same process and borrow copy handles.
                // Its process pseudo-handle is valid without a table slot;
                // it is not a movable resource or a blanket pseudo-handle bypass.
                if kind == "copy" && handle.0 == KHandle::CURRENT_PROCESS.raw() {
                    continue;
                }
                if kernel
                    .handles
                    .get(KHandle::from_raw(handle.0))
                    .map_err(Error::Kernel)?
                    .is_none()
                {
                    eprintln!(
                        "ipc: {} command {}: invalid {kind} handle {:#x}",
                        self.sessions[&id].session.name, rq.command, handle.0
                    );
                    return Ok(SyncStep::Complete(ResultCode::BAD_HANDLE));
                }
            }
        }
        // Handlers borrow the caller's table; there is no receiver-owned table
        // to retain a moved object after invalidating its caller handle.
        if rq.move_handles.len != 0 {
            return Err(Error::UnsupportedRequestMoves);
        }
        if matches!(rq.kind, HipcKind::Close | HipcKind::TipcClose) {
            // This protocol close does not consume the client's kernel handle.
            // As in runtime/ipc.c, CloseHandle releases its owned session later.
            return Ok(SyncStep::Complete(ResultCode::OK));
        }
        let mut rs = Response::default();
        let mut target = id;
        let mut dispatch = true;
        if let Some(info) = frame.domain {
            if info.input_count != 0 {
                return Err(Error::UnsupportedDomainInputs);
            }
            let object = self.sessions[&id]
                .domain
                .as_ref()
                .unwrap()
                .objects
                .get(&info.object)
                .copied();
            if let Some(wait) = object.and_then(|child| self.pending_sync(child)) {
                return Ok(SyncStep::Wait(wait));
            }
            match object {
                None => {
                    eprintln!(
                        "ipc: {} command {}: invalid domain object {:#x}",
                        self.sessions[&id].session.name, rq.command, info.object
                    );
                    rs.result = ResultCode::BAD_HANDLE;
                    dispatch = false;
                }
                Some(child) if info.command == 2 => {
                    self.sessions
                        .get_mut(&id)
                        .unwrap()
                        .domain
                        .as_mut()
                        .unwrap()
                        .objects
                        .remove(&info.object);
                    if info.object != 1 && child != id {
                        self.release(child);
                    }
                    dispatch = false;
                }
                Some(child) => target = child,
            }
        }
        if dispatch {
            if matches!(rq.kind, HipcKind::Control | HipcKind::ControlWithContext) {
                self.control(id, rq, &mut rs, kernel)?;
            } else {
                while let Some(delegate) = self.sessions[&target].delegate {
                    target = delegate;
                }
                let session = self.sessions[&target].session.clone();
                if session.name == "sm:" {
                    self.sm(rq, &mut rs, kernel)?;
                } else if let Some(mut object) = self.objects.remove(&target) {
                    let prepared = object.prepare(
                        rq,
                        &mut crate::ServiceContext {
                            store: self,
                            kernel,
                        },
                    );
                    let prepared = match prepared {
                        Ok(work) => work,
                        Err(error) => {
                            self.objects.insert(target, object);
                            return Err(command_error(error, session.name, rq.command));
                        }
                    };
                    if let Some(work) = prepared {
                        let loan = match self.loan_sync(id, target) {
                            Ok(loan) => loan,
                            Err(error) => {
                                self.objects.insert(target, object);
                                return Err(error);
                            }
                        };
                        return Ok(SyncStep::Work(SyncWork::new(
                            loan,
                            object,
                            work,
                            ReplyMode {
                                tipc: matches!(rq.kind, HipcKind::Tipc(_)),
                                domain: frame.domain.is_some(),
                                service: session.name,
                                command: rq.command,
                            },
                        )));
                    }
                    let result = object.dispatch(
                        rq,
                        &mut rs,
                        &mut crate::ServiceContext {
                            store: self,
                            kernel,
                        },
                    );
                    self.objects.insert(target, object);
                    result.map_err(|error| command_error(error, session.name, rq.command))?;
                } else {
                    (session.handler)(&session, rq, &mut rs)
                        .map_err(|error| command_error(error, session.name, rq.command))?;
                }
            }
        }
        let tipc = matches!(rq.kind, HipcKind::Tipc(_));
        let domain = frame.domain.is_some();
        self.finish_response(id, message, kernel, &mut rs, tipc, domain)
            .map(SyncStep::Complete)
    }

    pub(crate) fn finish_response(
        &mut self,
        id: u64,
        message: &mut [u8; IPC_MSG_BYTES],
        kernel: &mut Kernel,
        rs: &mut Response,
        tipc: bool,
        domain: bool,
    ) -> Result<ResultCode, Error> {
        self.validate_response_handles(rs, kernel)?;
        let mut objects = Vec::new();
        if domain {
            self.export_objects(id, rs, &mut objects, kernel)?;
        }
        encode_response(message, tipc, rs, domain.then_some(objects.as_slice()))?;
        Ok(ResultCode::OK)
    }

    fn validate_response_handles(&self, rs: &Response, kernel: &Kernel) -> Result<(), Error> {
        for list in [&rs.copy, &rs.move_handles] {
            if list.len > 8 {
                return Err(Error::Malformed("too many response handles"));
            }
            for (i, handle) in list.handles[..list.len as usize].iter().enumerate() {
                if kernel
                    .handles
                    .get(KHandle::from_raw(handle.0))
                    .map_err(Error::Kernel)?
                    .is_none()
                {
                    return Err(Error::BadHandle);
                }
                if std::ptr::eq(list, &rs.move_handles)
                    && (list.handles[..i].contains(handle)
                        || rs.copy.handles[..rs.copy.len as usize].contains(handle))
                {
                    return Err(Error::Malformed("duplicate moved handle"));
                }
            }
        }
        Ok(())
    }

    fn sm(
        &mut self,
        rq: &Request<'_>,
        rs: &mut Response,
        kernel: &mut Kernel,
    ) -> Result<(), Error> {
        match rq.command {
            0 => Ok(()), // In-process RegisterClient; no remote PID/session ownership.
            1 => {
                let bytes = read_arg(rq, 0, 8)?;
                let end = bytes.iter().position(|&b| b == 0).unwrap_or(8);
                let name =
                    std::str::from_utf8(&bytes[..end]).map_err(|_| Error::InvalidServiceName)?;
                let name = ServiceName::parse(name)?;
                rs.move_handles.handles[0] = self.lookup_service(&name, kernel)?;
                rs.move_handles.len = 1;
                Ok(())
            }
            command => Err(Error::UnknownCommand {
                service: "sm:",
                command,
            }),
        }
    }

    fn export_objects(
        &mut self,
        id: u64,
        rs: &mut Response,
        objects: &mut Vec<u32>,
        kernel: &mut Kernel,
    ) -> Result<(), Error> {
        if rs.move_handles.len > 8 {
            return Err(Error::Malformed("too many response handles"));
        }
        let mut exported = Vec::new();
        for &handle in &rs.move_handles.handles[..rs.move_handles.len as usize] {
            if let Ok(child) = self.resolve(handle, kernel) {
                if child != id && self.retains(child, id) {
                    return Err(Error::Malformed("domain ownership cycle"));
                }
                exported.push((handle, child));
            }
        }
        let domain = self.sessions[&id].domain.as_ref().unwrap();
        if domain.objects.len() + exported.len() >= DOMAIN_OBJECTS
            || domain.next.checked_add(exported.len() as u32).is_none()
        {
            return Err(Error::ResourceLimit);
        }
        let mut kept = 0;
        for i in 0..rs.move_handles.len as usize {
            let handle = rs.move_handles.handles[i];
            if let Some(&(_, child)) = exported.iter().find(|&&(h, _)| h == handle) {
                // A root alias is borrowed, like object 1, avoiding self-cycles.
                if child != id {
                    self.sessions.get_mut(&child).unwrap().refs += 1;
                }
                let domain = self.sessions.get_mut(&id).unwrap().domain.as_mut().unwrap();
                let object = domain.next;
                domain.next += 1;
                domain.objects.insert(object, child);
                objects.push(object);
                kernel.close_handle(KHandle::from_raw(handle.0));
            } else {
                rs.move_handles.handles[kept] = handle;
                kept += 1;
            }
        }
        rs.move_handles.len = kept as u8;
        self.drain_closed(kernel);
        Ok(())
    }
}
