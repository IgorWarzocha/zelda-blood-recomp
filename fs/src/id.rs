//! Account and application ids used by save mounts.

/// `nn::account::Uid` as two little-endian words. Save directories print high, then low.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct AccountUid {
    pub low: u64,
    pub high: u64,
}

impl AccountUid {
    pub fn directory_name(self) -> String {
        format!("{:016x}{:016x}", self.high, self.low)
    }
}

/// `nn::ApplicationId`, passed in one register.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ApplicationId(pub u64);

/// `RT_APPLICATION_ID` from `runtime/host.h`. Save queries accept this id only.
pub const APPLICATION_ID: ApplicationId = ApplicationId(0x0400_4860_24de_c000);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_directory_prints_high_then_low() {
        let uid = AccountUid {
            low: 0x11,
            high: 0x22,
        };
        assert_eq!(uid.directory_name(), "00000000000000220000000000000011");
    }
}
