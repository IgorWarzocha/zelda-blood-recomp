//! Validate only the command at the replay cursor, after its ordered waits.
//! Materialize earlier completed image owners before inspecting canonical bytes;
//! do not execute the command, publish callbacks, or advance completion tickets.
mod buffers;
mod images;

use super::{Error, Executor, Runtime};
use std::fmt::{self, Display, Formatter};

// Keep diagnostic formatting out of successful resource validation.
struct Context<F>(F);

impl<F: Fn(&mut Formatter<'_>) -> fmt::Result> Display for Context<F> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        (self.0)(formatter)
    }
}

#[derive(Default)]
pub(super) struct Issues {
    entries: Vec<String>,
    occurrences: usize,
    omitted: usize,
    dependency: Option<crate::native::ReplayEpoch>,
}

impl Issues {
    pub(super) fn push(&mut self, message: impl Into<String>) {
        self.occurrences += 1;
        let mut message = message.into();
        if message.len() > 2048 {
            let mut end = 2048;
            while !message.is_char_boundary(end) {
                end -= 1;
            }
            message.truncate(end);
            message.push_str(" [detail truncated]");
        }
        if self.entries.contains(&message) {
            return;
        }
        if self.entries.len() < 64 {
            self.entries.push(message);
        } else {
            self.omitted += 1;
        }
    }

    pub(super) fn check<T>(
        &mut self,
        context: &(impl Display + ?Sized),
        result: Result<T, Error>,
    ) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                if let Some(epoch) = error.replay_dependency() {
                    self.dependency = Some(match self.dependency {
                        Some(old) if old.0 > epoch.0 => old,
                        _ => epoch,
                    });
                    return None;
                }
                self.push(format!("{context}: {error:?}"));
                None
            }
        }
    }

    pub(super) fn finish(self) -> Result<(), Error> {
        if let Some(epoch) = self.dependency {
            return Err(Error::ReplayDependency(epoch));
        }
        if self.occurrences == 0 {
            return Ok(());
        }
        Err(Error::Unsupported(format!(
            "command preflight: {} issue occurrences; {} retained unique issues; {} omitted occurrences (64-issue limit); draw/dispatch not executed\n{}",
            self.occurrences,
            self.entries.len(),
            self.omitted,
            self.entries.join("\n")
        )))
    }
}

impl Executor {
    pub(super) fn preflight_resources(
        &mut self,
        runtime: &Runtime,
        shader: &shader::TranslatedShader,
        control: &[u8],
        code: &[u8],
        issues: &mut Issues,
    ) {
        let context = Context(|f: &mut Formatter<'_>| {
            write!(f, "stage={:?} key={:?}", shader.stage, shader.cache_key)
        });
        if shader.requires_cooperative_matrix {
            if shader.stage != shader::Stage::Compute {
                issues.push(format!(
                    "{context}: cooperative matrix requires compute stage"
                ));
            } else if self
                .gpu
                .validate_cooperative_compute(shader.local_size)
                .is_err()
            {
                issues.push(format!("{context}: cooperative matrix requires enabled F16 tiles and a legal full 32-lane compute workgroup {:?}", shader.local_size));
            }
        }
        let mut bindings = std::collections::HashSet::new();
        for (kind, resources) in [
            ("uniform", &shader.uniform_buffers),
            ("storage", &shader.storage_buffers),
            ("texture", &shader.textures),
            ("image", &shader.images),
        ] {
            for resource in resources {
                let at = Context(|f: &mut Formatter<'_>| {
                    write!(
                        f,
                        "{context} {kind} set={} binding={} slot={} count={}",
                        resource.set,
                        resource.binding,
                        resource.slot,
                        resource.count.max(1)
                    )
                });
                if resource.set != 0 || resource.binding == 0 {
                    issues.push(format!("{at}: unsupported descriptor set layout"));
                }
                if !bindings.insert((resource.set, resource.binding)) {
                    issues.push(format!("{at}: duplicate descriptor binding"));
                }
                if matches!(kind, "texture" | "image") && resource.sampler_type & 0xff == 2 {
                    issues.push(format!("{at}: texel buffer descriptor"));
                }
            }
        }
        self.preflight_buffers(runtime, shader, control, code, issues);
        self.preflight_images(runtime, shader, issues);
    }
}
