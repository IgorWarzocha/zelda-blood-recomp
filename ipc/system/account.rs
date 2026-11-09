//! One offline local user, from `nn::account` in `runtime/ov_system.c`.

use std::path::Path;

use crate::Error;

/// Unknown user handle or uid (`ACCOUNT_R_INVALID`).
pub const INVALID: crate::ResultCode = crate::ResultCode(0x7c67);

pub const NICKNAME_BYTES: usize = 33;
pub const OPEN_USERS: usize = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Uid {
    pub lo: u64,
    pub hi: u64,
}

impl Uid {
    pub fn is_empty(self) -> bool {
        self.lo == 0 && self.hi == 0
    }

    pub fn to_bytes(self) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&self.lo.to_le_bytes());
        bytes[8..].copy_from_slice(&self.hi.to_le_bytes());
        bytes
    }

    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        let mut lo = [0u8; 8];
        let mut hi = [0u8; 8];
        lo.copy_from_slice(&bytes[..8]);
        hi.copy_from_slice(&bytes[8..]);
        Self {
            lo: u64::from_le_bytes(lo),
            hi: u64::from_le_bytes(hi),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserHandle {
    pub uid: Uid,
    pub token: u64,
}

#[derive(Clone, Debug)]
pub struct Account {
    uid: Uid,
    tokens: [u64; OPEN_USERS],
    next_token: u64,
}

impl Account {
    pub fn from_uid(uid: Uid) -> Result<Self, Error> {
        if uid.is_empty() {
            return Err(Error::Fatal("account: empty local account identity"));
        }
        Ok(Self {
            uid,
            tokens: [0; OPEN_USERS],
            next_token: 1,
        })
    }

    /// Load `<profile>/account.uid`, or create it. The file is 16 bytes.
    pub fn load(profile: &Path) -> Result<Self, Error> {
        std::fs::create_dir_all(profile)
            .map_err(|_| Error::Fatal("account: cannot create profile"))?;
        let path = profile.join("account.uid");
        let uid = match std::fs::read(&path) {
            Ok(bytes) if bytes.len() == 16 => {
                let mut raw = [0u8; 16];
                raw.copy_from_slice(&bytes);
                let uid = Uid::from_bytes(raw);
                if uid.is_empty() {
                    return Err(Error::Fatal(
                        "account: account.uid is not a local account identity (16 bytes)",
                    ));
                }
                uid
            }
            Ok(_) => {
                return Err(Error::Fatal(
                    "account: account.uid is not a local account identity (16 bytes)",
                ));
            }
            Err(_) => {
                let uid = random_uid()?;
                let tmp = profile.join("account.uid.tmp");
                std::fs::write(&tmp, uid.to_bytes())
                    .and_then(|_| std::fs::rename(&tmp, &path))
                    .map_err(|_| Error::Fatal("account: persist the local account identity"))?;
                uid
            }
        };
        Self::from_uid(uid)
    }

    pub fn uid(&self) -> Uid {
        self.uid
    }

    pub fn open_preselected(&mut self) -> Result<Option<UserHandle>, Error> {
        let slot = self.tokens.iter().position(|token| *token == 0);
        let Some(slot) = slot else {
            return Ok(None);
        };
        let token = self.next_token;
        self.next_token = self.next_token.saturating_add(1);
        self.tokens[slot] = token;
        Ok(Some(UserHandle {
            uid: self.uid,
            token,
        }))
    }

    pub fn close(&mut self, handle: UserHandle) -> Result<(), Error> {
        if !self.valid(handle) {
            return Err(Error::Fatal(
                "nn::account::CloseUser: not an open user handle",
            ));
        }
        for token in &mut self.tokens {
            if *token == handle.token {
                *token = 0;
            }
        }
        Ok(())
    }

    pub fn user_id(&self, handle: UserHandle) -> Result<Uid, crate::ResultCode> {
        if self.valid(handle) {
            Ok(self.uid)
        } else {
            Err(INVALID)
        }
    }

    pub fn last_opened(&self) -> Uid {
        self.uid
    }

    pub fn exists(&self, uid: Uid) -> bool {
        uid == self.uid
    }

    /// 33-byte nickname. `"Local"` for the local uid, invalid otherwise.
    pub fn nickname(&self, uid: Uid) -> Result<[u8; NICKNAME_BYTES], crate::ResultCode> {
        if uid != self.uid {
            return Err(INVALID);
        }
        let mut name = [0u8; NICKNAME_BYTES];
        name[..5].copy_from_slice(b"Local");
        Ok(name)
    }

    fn valid(&self, handle: UserHandle) -> bool {
        handle.uid == self.uid && self.tokens.contains(&handle.token) && handle.token != 0
    }
}

fn random_uid() -> Result<Uid, Error> {
    let bytes = std::fs::read("/dev/urandom").map_err(|_| Error::Fatal("account: random uid"))?;
    if bytes.len() < 16 {
        return Err(Error::Fatal("account: random uid"));
    }
    let mut raw = [0u8; 16];
    raw.copy_from_slice(&bytes[..16]);
    let uid = Uid::from_bytes(raw);
    if uid.is_empty() {
        return Err(Error::Fatal("account: random uid"));
    }
    Ok(uid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_user_handle_nickname_and_full_table() {
        let mut account = Account::from_uid(Uid { lo: 1, hi: 2 }).unwrap();
        assert!(Account::from_uid(Uid::default()).is_err());
        let handle = account.open_preselected().unwrap().unwrap();
        assert_eq!(account.user_id(handle).unwrap(), account.uid());
        assert_eq!(
            account.user_id(UserHandle {
                uid: account.uid(),
                token: 99
            }),
            Err(INVALID)
        );
        assert_eq!(&account.nickname(account.uid()).unwrap()[..6], b"Local\0");
        assert_eq!(account.nickname(Uid { lo: 9, hi: 9 }), Err(INVALID));
        assert!(!account.exists(Uid { lo: 9, hi: 9 }));
        account.close(handle).unwrap();
        assert!(account.close(handle).is_err());
        for _ in 0..OPEN_USERS {
            assert!(account.open_preselected().unwrap().is_some());
        }
        assert!(account.open_preselected().unwrap().is_none());
    }
}
