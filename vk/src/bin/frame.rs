//! Present one frame on a discrete RADV device.
//!
//! Run this on the desktop with the Radeon 9070 XT. An integrated GPU is refused
//! before a device is created.

use vk::{Backend, ReplayOp, Submission};

fn main() {
    let mut backend = match Backend::open() {
        Ok(backend) => backend,
        Err(err) => {
            eprintln!("discrete RADV device unavailable ({err:?})");
            std::process::exit(2);
        }
    };
    let submission = Submission::new(
        1,
        vec![vec![
            ReplayOp::Draw(3),
            ReplayOp::Dispatch { x: 1, y: 1, z: 1 },
        ]],
    );
    if let Err(err) = backend
        .submit(submission)
        .and_then(|_| backend.pump().map(|_| ()))
    {
        eprintln!("replay submit failed at {}: {err:?}", backend.gpu_step());
        std::process::exit(1);
    }
    match backend.render_frame() {
        Ok(frame) if frame.verified() => {
            println!(
                "device {} {}x{} stamp {:08x} desktop {}",
                frame.device, frame.width, frame.height, frame.stamp, frame.desktop
            );
        }
        Ok(frame) => {
            eprintln!(
                "frame was not the drawn color at {}: {frame:?}",
                backend.gpu_step()
            );
            std::process::exit(1);
        }
        Err(err) => {
            eprintln!("present failed at {}: {err:?}", backend.gpu_step());
            std::process::exit(1);
        }
    }
}
