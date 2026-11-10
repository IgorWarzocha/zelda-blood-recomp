use host_cb::HostEntry;

use super::{io, lifecycle, poll, resolve};

macro_rules! entries {
    ($($function:path => [$($name:literal),+ $(,)?]),+ $(,)?) => {
        &[$($(HostEntry { name: $name, function: $function },)+)+]
    };
}

/// Supplied SDK export spellings, matching the complete C strong-override family.
pub(crate) const OVERRIDES: &[HostEntry] = entries! {
    lifecycle::initialize => [
        "_ZN2nn6socket10InitializeERKNS0_6ConfigE",
        "_ZN2nn6socket10InitializeEPvmmi", "nnsocketInitialize",
    ],
    lifecycle::initialized => ["_ZN2nn6socket13IsInitializedEv"],
    lifecycle::finalize => ["_ZN2nn6socket8FinalizeEv", "nnsocketFinalize"],
    lifecycle::get_errno => ["nnsocketGetLastErrno", "_ZN2nn6socket12GetLastErrnoEv"],
    lifecycle::set_errno => [
        "nnsocketSetLastErrno", "_ZN2nn6socket12SetLastErrnoEi",
        "_ZN2nn6socket12SetLastErrorENS0_5ErrnoE",
    ],
    io::eventfd => ["_ZN2nn6socket7EventFdEmNS0_12EventFdFlagsE", "nnsocketEventFd"],
    io::event_read => ["_ZN2nn6socket11EventFdReadEiPm", "nnsocketEventFdRead"],
    io::event_write => ["_ZN2nn6socket12EventFdWriteEim", "nnsocketEventFdWrite"],
    io::read_bytes => ["_ZN2nn6socket4ReadEiPvm", "nnsocketRead"],
    io::write_bytes => ["_ZN2nn6socket5WriteEiPKvm", "nnsocketWrite"],
    io::close => ["nnsocketClose", "_ZN2nn6socket5CloseEi"],
    io::fcntl => [
        "nnsocketFcntl", "_ZN2nn6socket5FcntlEiiz",
        "_ZN2nn6socket5FcntlEiNS0_12FcntlCommandEz",
    ],
    poll::poll => [
        "nnsocketPoll", "_ZN2nn6socket4PollEPNS0_6PollFdEmi", "_ZN2nn6socket4PollEP6pollfdmi",
    ],
    resolve::socket => ["nnsocketSocket"],
    resolve::not_socket => [
        "nnsocketConnect", "nnsocketBind", "nnsocketListen", "nnsocketAccept",
        "nnsocketShutdown", "nnsocketSend", "nnsocketRecv", "nnsocketSendMsg",
        "nnsocketRecvMsg", "nnsocketSetSockOpt",
        "_ZN2nn6socket10SetSockOptEiNS0_5LevelENS0_6OptionEPKvj",
        "nnsocketGetSockOpt", "nnsocketGetSockName", "nnsocketGetPeerName",
    ],
    resolve::getaddrinfo => ["nnsocketGetAddrInfo", "nnsocketGetAddrInfoWithOptions"],
    resolve::freeaddrinfo => ["nnsocketFreeAddrInfo"],
    resolve::resolver_option => ["nnsocketResolverSetOption", "nnsocketResolverGetOption"],
    lifecycle::ssl_initialize => ["_ZN2nn3ssl10InitializeEv", "nnsslInitialize"],
    lifecycle::ssl_finalize => ["_ZN2nn3ssl8FinalizeEv", "nnsslFinalize"],
    lifecycle::environment => ["_ZN2nn3nsd24GetEnvironmentIdentifierEPNS0_21EnvironmentIdentifierE"],
};
