//! Retain selected observation through asynchronous canonical completion.
use super::*;
use std::sync::{Arc, Mutex};

pub(super) struct Canonical {
    path: PathBuf,
    metadata: File,
    captured: [bool; 2],
}

pub(in crate::native) struct WorldReadback {
    sink: Arc<Mutex<Canonical>>,
    pair: Pair,
    component: usize,
    serial: u64,
    gpu: u64,
}

impl Canonical {
    pub(super) fn new(path: &std::path::Path, metadata: &File) -> Result<Self, Error> {
        Ok(Self {
            path: path.to_owned(),
            metadata: metadata
                .try_clone()
                .map_err(|e| Error::Unsupported(format!("world metadata clone: {e}")))?,
            captured: [false; 2],
        })
    }

    pub(super) fn complete(&self) -> bool {
        self.captured == [true; 2]
    }
}

impl Audit {
    pub(in crate::native::replay) fn world_readback(
        &self,
        serial: u64,
        gpu: u64,
    ) -> Result<Option<WorldReadback>, Error> {
        if !self.world_enabled() {
            return Ok(None);
        }
        let world = self.world.as_ref().unwrap();
        let Some(pair) = &world.pair else {
            return Ok(None);
        };
        let component = [&pair.color, &pair.depth]
            .iter()
            .position(|image| image.serial == serial || image.gpu == gpu);
        let Some(component) = component else {
            return Ok(None);
        };
        if world
            .canonical
            .lock()
            .map_err(|_| Error::Argument)?
            .captured[component]
        {
            return Ok(None);
        }
        Ok(Some(WorldReadback {
            sink: world.canonical.clone(),
            pair: pair.clone(),
            component,
            serial,
            gpu,
        }))
    }
}

impl WorldReadback {
    /// The caller has physical and storage-fault proof, and has validated the
    /// immutable canonical generation. This does not publish guest bytes.
    pub(in crate::native) fn observe(
        &self,
        format: v::Format,
        extent: [u32; 3],
        level: u32,
        layer: u32,
        generation: u64,
        bytes: &[u8],
    ) -> Result<(), Error> {
        let image = if self.component == 0 {
            &self.pair.color
        } else {
            &self.pair.depth
        };
        let expected_format = if self.component == 0 {
            v::Format::B10G11R11_UFLOAT_PACK32
        } else {
            v::Format::D32_SFLOAT
        };
        if level != 0
            || layer != 0
            || format != expected_format
            || extent != [image.desc.width, image.desc.height, 1]
            || bytes.len() as u64 != u64::from(image.desc.width) * u64::from(image.desc.height) * 4
        {
            return Err(Error::Unsupported(
                "world canonical observation geometry/format mismatch".into(),
            ));
        }
        let mut sink = self.sink.lock().map_err(|_| Error::Argument)?;
        if sink.captured[self.component] {
            return Ok(());
        }
        let name = if self.component == 0 {
            "canonical-forward-hdr-b10g11r11.bin"
        } else {
            "canonical-forward-depth-d32.bin"
        };
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(sink.path.join(name))
            .map_err(|e| Error::Unsupported(format!("world canonical {name}: {e}")))?;
        file.write_all(bytes)
            .map_err(|e| Error::Unsupported(format!("world canonical pixels: {e}")))?;
        let line = format!(
            "canonical-observation file={name} serial={} gpu={} generation={generation} format={format:?} extent={extent:?} pair_at_recording={:?} physical_and_faults_validated=true before_conversion=true before_publication=true\n",
            self.serial, self.gpu, self.pair
        );
        sink.metadata
            .write_all(line.as_bytes())
            .map_err(|e| Error::Unsupported(format!("world canonical metadata: {e}")))?;
        sink.captured[self.component] = true;
        if sink.complete() {
            sink.metadata.write_all(b"STATUS complete-canonical-observations; individually captured at real immutable readback boundaries, NOT an atomic same-prefix pair; no extra GPU readback or canonical publication\n")
                .map_err(|e| Error::Unsupported(format!("world canonical completion: {e}")))?;
            eprintln!(
                "nvn: world canonical observations complete path={:?}; two real target readbacks, not an atomic frame pair",
                sink.path
            );
        }
        Ok(())
    }
}
