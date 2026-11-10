use super::{Error, Session};

impl Session {
    pub(crate) fn mirror_audio(&self) -> Result<(), Error> {
        audio::set_master_volume(self.settings.double("TOTK_VOLUME")? as f32).map_err(Error::Audio)
    }
}
