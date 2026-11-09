// Session/domain control semantics follow runtime/ipc.c; see THIRD_PARTY_NOTICES.md.
use crate::session::Domain;
use crate::{Error, Request, Response, ResultCode, SessionStore, read_arg, write_out};
use kernel::Kernel;

impl SessionStore {
    pub(crate) fn control(
        &mut self,
        id: u64,
        rq: &Request<'_>,
        rs: &mut Response,
        kernel: &mut Kernel,
    ) -> Result<(), Error> {
        match rq.command {
            0 => {
                let entry = self.sessions.get_mut(&id).ok_or(Error::BadHandle)?;
                let domain = entry.domain.get_or_insert_with(|| Domain {
                    objects: [(1, id)].into_iter().collect(),
                    next: 2,
                });
                if domain.objects.contains_key(&1) {
                    write_out(rs, &1u32.to_le_bytes())?;
                } else {
                    rs.result = ResultCode::BAD_HANDLE;
                }
            }
            1 => {
                let object = u32::from_le_bytes(read_arg(rq, 0, 4)?.try_into().unwrap());
                let target = self.sessions[&id]
                    .domain
                    .as_ref()
                    .and_then(|d| d.objects.get(&object))
                    .copied();
                if let Some(target) = target {
                    let session = self.sessions[&target].session.clone();
                    let handle = self.session_new(session.name, session.handler, kernel)?;
                    let copy = self.resolve(handle, kernel)?;
                    self.sessions.get_mut(&copy).unwrap().delegate = Some(target);
                    self.sessions.get_mut(&target).unwrap().refs += 1;
                    rs.move_handles.handles[0] = handle;
                    rs.move_handles.len = 1;
                } else {
                    rs.result = ResultCode::BAD_HANDLE;
                }
            }
            2 | 4 => {
                if rq.command == 4 {
                    read_arg(rq, 0, 4)?;
                }
                rs.move_handles.handles[0] = self.clone_handle(id, kernel)?;
                rs.move_handles.len = 1;
            }
            3 => write_out(rs, &0x8000u16.to_le_bytes())?,
            command => {
                return Err(Error::UnknownCommand {
                    service: self.sessions[&id].session.name,
                    command,
                });
            }
        }
        Ok(())
    }
}
