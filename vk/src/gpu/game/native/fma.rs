//! Enforce enabled FMA widths during the existing raw Vulkan shader admission.
use crate::Error;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Types(HashMap<u32, u32>);

impl Types {
    pub(super) fn validate(&mut self, words: &[u32], half: bool, float: bool) -> Result<(), Error> {
        match (words[0] & 0xffff, words.len()) {
            (22, 3) => {
                self.0.insert(words[1], words[2]);
            }
            (23, 4) => {
                if let Some(&width) = self.0.get(&words[2]) {
                    self.0.insert(words[1], width);
                }
            }
            (4427, 6) => {
                let supported = match self.0.get(&words[1]) {
                    Some(16) => half,
                    Some(32) => float,
                    Some(_) => false,
                    None => return Err(Error::Shader),
                };
                if !supported {
                    return Err(unavailable());
                }
            }
            (4427, _) => return Err(Error::Shader),
            (17, 2) if words[1] == 6030 && !half && !float => return Err(unavailable()),
            _ => {}
        }
        Ok(())
    }
}

fn unavailable() -> Error {
    eprintln!(
        "vk.native_shader: exact FMA requires enabled width-specific VK_KHR_shader_fma features"
    );
    Error::Unsupported
}
