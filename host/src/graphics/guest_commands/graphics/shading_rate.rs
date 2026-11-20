//! Palette writes are independent of the texture binding and take effect at draw.
use super::*;

const FULL: u64 = 0x5555_5555_5555_5555;

#[derive(Clone)]
pub(crate) struct RateImage(Arc<TextureBinding>);

impl PartialEq for RateImage {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Graphics {
    pub(in crate::graphics::guest_commands) fn set_rate_image(
        &mut self,
        resources: &Resources,
        call: &Call<'_>,
    ) -> Result<(), BootFault> {
        let x = &call.cpu.x;
        self.rate_image =
            Some(attachment(resources, x[1], x[2])?.map(|image| RateImage(Arc::new(image))));
        Ok(())
    }

    pub(super) fn set_palette(&mut self, call: &Call<'_>) -> Result<(), BootFault> {
        let x = &call.cpu.x;
        let index = count(x[1] as u32 as u64, 15)?;
        let mut word = FULL;
        if x[3] != 0 {
            let entries = count(x[2] as u32 as u64, 16)?;
            if entries > 0 {
                for (i, raw) in call.read(x[3], entries * 4)?.chunks_exact(4).enumerate() {
                    let rate = u32::from_le_bytes(raw.try_into().unwrap());
                    if rate > 11 {
                        return Err(fault(("invalid NVN shading rate", rate)));
                    }
                    word = (word & !(15 << (4 * i))) | (u64::from(rate) << (4 * i));
                }
            }
        }
        self.palettes[index] = Some(word);
        Ok(())
    }

    pub(in crate::graphics::guest_commands) fn check_rate_image(&self) -> Result<(), BootFault> {
        if let Some(Some(image)) = &self.rate_image {
            let rows = if self.rate_viewport == Some(true) {
                1
            } else {
                16
            };
            if self.palettes[..rows]
                .iter()
                .any(|row| row.unwrap_or(FULL) != FULL)
            {
                return Err(fault((
                    "native draw requires shading-rate attachment",
                    image.0.storage,
                    self.rate_viewport,
                    self.palettes,
                )));
            }
        }
        Ok(())
    }
}
