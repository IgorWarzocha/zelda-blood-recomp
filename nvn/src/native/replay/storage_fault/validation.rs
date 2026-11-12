//! Exact immutable fault verdict decoding; never infer successful execution.
use super::*;

impl Check {
    pub(super) fn fault_bytes(&self) -> u64 {
        if self.native_scalar_capture {
            ((shader::native::FAULT_WORDS + shader::native::FAULT_CAPTURE_WORDS) * 4) as u64
        } else {
            FAULT_BYTES
        }
    }

    pub(super) fn range_count(&self) -> usize {
        1 + self.capture.as_ref().map_or(0, |inputs| inputs.count())
    }

    pub(super) fn validate_ranges(&self, ranges: &[&[u8]]) -> Result<(), Error> {
        let Some((latch, inputs)) = ranges.split_first() else {
            return Err(Error::Argument);
        };
        match self.validate(latch) {
            Err(error) => {
                let Some(capture) = &self.capture else {
                    return Err(error);
                };
                // A capture failure must never turn the original GPU fault
                // into success or publish this command's outputs.
                let saved = match capture.save_fault(&error, latch, inputs) {
                    Ok(path) => format!("same-dispatch GPU inputs saved to {}", path.display()),
                    Err(capture_error) => {
                        format!("same-dispatch GPU input capture INCOMPLETE: {capture_error:?}")
                    }
                };
                Err(error.context(saved))
            }
            Ok(()) => Ok(()),
        }
    }

    pub(super) fn validate(&self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() != self.fault_bytes() as usize {
            return Err(Error::Argument);
        }
        let words: [u32; 8] = std::array::from_fn(|word| {
            u32::from_le_bytes(bytes[word * 4..word * 4 + 4].try_into().unwrap())
        });
        if self.direct_native {
            let expected_cookie = self
                .native_context
                .as_ref()
                .and_then(|context| context.expected_cookie());
            if expected_cookie != Some(words[7]) {
                return Err(Error::Unsupported(format!(
                    "native Ampere fault verdict allocation cookie mismatch: stage={:?} source={:?} expected={expected_cookie:#x?} observed={:#x} fault_words={words:#x?} immutable_native_context={:#x?}; command outputs/completion not published",
                    self.stage, self.key, words[7], self.native_context
                )));
            }
            if words[0] != 1 {
                return Err(Error::Unsupported("native Ampere fault verdict was not enabled; command outputs/completion not published".into()));
            }
            if words[1] != 0 {
                let address = u64::from(words[2]) | (u64::from(words[3]) << 32);
                let scalar_snapshot = self
                    .native_scalar_capture
                    .then(|| scalars::decode(&bytes[FAULT_BYTES as usize..]));
                if words[5] & shader::native::ACCESS_SAMPLER_WRAP != 0 {
                    let modes = words[5] >> shader::native::SAMPLER_WRAP_SHIFT;
                    let raw_wrap = [modes & 7, (modes >> 3) & 7, (modes >> 6) & 7];
                    return Err(Error::Unsupported(format!(
                        "executed native sampler wrap requires filter/offset lowering: stage={:?} source={:?} misses={} sampler_id={address:#x} raw_wrap={raw_wrap:?} native_site=+{:#x} access={:#x} fault_words={words:#x?} immutable_native_context={:#x?}; actual selected S/T/R modes, not a missing image; command outputs/completion not published",
                        self.stage, self.key, words[1], words[4], words[5], self.native_context
                    )));
                }
                return Err(Error::Unsupported(format!(
                    "executed native Ampere access has no coherent resource: stage={:?} source={:?} misses={} first_address={address:#x} native_site=+{:#x} access={:#x} bytes={} fault_words={words:#x?} first_fault_gpu_scalars={scalar_snapshot:#x?} immutable_native_context={:#x?}; command outputs/completion not published",
                    self.stage,
                    self.key,
                    words[1],
                    words[4],
                    words[5],
                    words[6],
                    self.native_context
                )));
            }
            return Ok(());
        }
        if words[2] != 0 && words[6] == 0x10000 {
            return Err(Error::Unsupported(format!(
                "executed native bindless lookup has no compatible registered descriptor: stage={:?} key={:?} misses={} handle={:#x} source_word={} guest_site=+{:#x} map_binding={}; command outputs/completion not published",
                self.stage, self.key, words[1], words[3], words[4], words[5], words[7]
            )));
        }
        if words[2] != 0 {
            let address = u64::from(words[3]) | u64::from(words[4]) << 32;
            return Err(Error::Unsupported(format!(
                "executed guarded GPU storage access has no available candidate: stage={:?} key={:?} misses={} first_address={address:#x} guest_site=+{:#x} instruction={} storage_kind={}; immutable_recording_context={:#x?}; root_words=None means not captured, candidate_size=0 means unsized, descriptor=(gpu,offset,bytes), support_words=[guest_lo,guest_hi,physical_lo,physical_hi]; command outputs/completion not published",
                self.stage, self.key, words[1], words[5], words[6], words[7], self.context
            )));
        }
        Ok(())
    }
}
