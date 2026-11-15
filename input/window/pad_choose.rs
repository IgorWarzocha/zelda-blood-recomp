//! Which button pad the next poll should open.
//!
//! The first list is a baseline, not a batch of arrivals. A later id takes
//! over. The open pad stays while it is still there and nothing new arrived.
//! `TOTK_PAD_DEVICE` applies at startup and again whenever that string changes.

pub(super) struct Identity {
    pub id: u32,
    pub key: String,
}

pub(super) struct Selection {
    seen: Vec<u32>,
    pending: u32,
    initialized: bool,
    preferred: String,
}

impl Selection {
    pub fn new() -> Self {
        Self {
            seen: Vec::new(),
            pending: 0,
            initialized: false,
            preferred: String::new(),
        }
    }

    /// `current` is 0 when no button pad is connected.
    pub fn choose(&mut self, devices: &[Identity], preferred: &str, current: u32) -> u32 {
        let wanted = if !self.initialized || preferred != self.preferred {
            self.baseline(devices, preferred, current)
        } else {
            self.follow(devices, current)
        };
        self.seen.clear();
        self.seen.extend(devices.iter().map(|device| device.id));
        self.initialized = true;
        wanted
    }

    fn baseline(&mut self, devices: &[Identity], preferred: &str, current: u32) -> u32 {
        let mut wanted = devices
            .iter()
            .find(|device| device.key == preferred)
            .map(|device| device.id)
            .unwrap_or(0);
        if wanted == 0 {
            wanted = devices.first().map(|device| device.id).unwrap_or(0);
        }
        self.pending = if wanted != current { wanted } else { 0 };
        self.preferred = preferred.to_string();
        wanted
    }

    fn follow(&mut self, devices: &[Identity], current: u32) -> u32 {
        if self.pending == current || !devices.iter().any(|device| device.id == self.pending) {
            self.pending = 0;
        }
        for device in devices {
            if !self.seen.contains(&device.id) {
                // Several arrivals in one poll: the last enumerated one wins.
                self.pending = device.id;
            }
        }
        if self.pending != 0 {
            return self.pending;
        }
        if devices.iter().any(|device| device.id == current) {
            return current;
        }
        devices.first().map(|device| device.id).unwrap_or(0)
    }
}
