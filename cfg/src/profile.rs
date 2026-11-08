//! Device profile: `deck` or `desktop`.
//!
//! `TOTK_DEVICE_PROFILE=deck` selects the Deck. Any other set value except
//! `auto` selects the desktop. `auto` follows the machine: `SteamDeck=1`, or a
//! Valve board whose product is Jupiter or Galileo. The first answer sticks.

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use crate::state::Inner;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceProfile {
    Desktop,
    Deck,
}

impl Inner {
    pub(crate) fn device_profile(&self) -> DeviceProfile {
        if let Some(profile) = self.lock().profile {
            return profile;
        }
        let set = self.raw_get("TOTK_DEVICE_PROFILE");
        let deck = self.getenv("SteamDeck").as_deref() == Some("1") || valve_board();
        let profile = resolve(set.as_deref(), deck);
        let mut table = self.lock();
        if table.profile.is_none() {
            table.profile = Some(profile);
        }
        table.profile.unwrap_or(profile)
    }
}

fn resolve(set: Option<&str>, deck_machine: bool) -> DeviceProfile {
    if set == Some("deck") {
        return DeviceProfile::Deck;
    }
    if set.is_some_and(|value| !value.is_empty() && value != "auto") {
        return DeviceProfile::Desktop;
    }
    if deck_machine {
        DeviceProfile::Deck
    } else {
        DeviceProfile::Desktop
    }
}

fn valve_board() -> bool {
    read_line(Path::new("/sys/class/dmi/id/board_vendor")).as_deref() == Some("Valve")
        && matches!(
            read_line(Path::new("/sys/class/dmi/id/product_name")).as_deref(),
            Some("Jupiter") | Some("Galileo")
        )
}

fn read_line(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut line = String::new();
    BufReader::new(file).read_line(&mut line).ok()?;
    let end = line.find(['\r', '\n']).unwrap_or(line.len());
    line.truncate(end);
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::resolve;
    use crate::profile::DeviceProfile;

    #[test]
    fn explicit_profile_wins_over_the_machine() {
        assert_eq!(resolve(Some("deck"), false), DeviceProfile::Deck);
        assert_eq!(resolve(Some("desktop"), true), DeviceProfile::Desktop);
        assert_eq!(resolve(Some("auto"), true), DeviceProfile::Deck);
        assert_eq!(resolve(Some(""), false), DeviceProfile::Desktop);
        assert_eq!(resolve(None, true), DeviceProfile::Deck);
    }
}
