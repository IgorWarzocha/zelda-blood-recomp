//! OoT scene camera contract from `vk_fsr411_scene.cpp`.
//!
//! `camera` is the GPU-visible c3 block: world-to-view rows 0..2, world-to-clip
//! rows 3..6, projection rows 7..10, view-to-world rows 11..13, near/far row 14.

use crate::error::Error;

pub type Camera = [[f32; 4]; 21];

#[derive(Clone, Copy, Debug)]
pub struct SceneView {
    pub width: u32,
    pub height: u32,
    pub frame: u64,
    pub camera: Camera,
}

/// Column-major clip matrix from projection rows 3..6, stored the way the C helper writes it.
pub fn clip_matrix(camera: &Camera) -> [f32; 16] {
    let mut matrix = [0.0; 16];
    for row in 0..4 {
        for column in 0..4 {
            matrix[column * 4 + row] = camera[row + 3][column];
        }
    }
    matrix
}

pub fn inverse_clip(camera: &Camera) -> Result<[f32; 16], Error> {
    let matrix = clip_matrix(camera);
    let mut rows = [[0.0f64; 8]; 4];
    for row in 0..4 {
        for column in 0..4 {
            rows[row][column] = f64::from(matrix[column * 4 + row]);
        }
        rows[row][row + 4] = 1.0;
    }
    for column in 0..4 {
        let mut pivot = column;
        for row in column + 1..4 {
            if rows[row][column].abs() > rows[pivot][column].abs() {
                pivot = row;
            }
        }
        if rows[pivot][column].abs() < 1e-10 {
            return Err(Error::Scene("singular guest camera matrix".into()));
        }
        rows.swap(pivot, column);
        let scale = rows[column][column];
        for entry in &mut rows[column] {
            *entry /= scale;
        }
        for row in 0..4 {
            if row == column {
                continue;
            }
            let factor = rows[row][column];
            for k in 0..8 {
                rows[row][k] -= factor * rows[column][k];
            }
        }
    }
    let mut inverse = [0.0; 16];
    for row in 0..4 {
        for column in 0..4 {
            inverse[column * 4 + row] = rows[row][column + 4] as f32;
        }
    }
    Ok(inverse)
}

/// Projection jitter in render pixels. Guest +Y maps to screen -Y.
pub fn jitter(camera: &Camera, width: u32, height: u32) -> [f32; 2] {
    [
        -camera[7][2] * width as f32 * 0.5,
        camera[8][2] * height as f32 * 0.5,
    ]
}

pub fn validate(view: &SceneView) -> Result<(), Error> {
    if view.camera.iter().flatten().any(|value| !value.is_finite()) {
        return Err(Error::Scene("nonfinite guest camera data".into()));
    }
    let camera = &view.camera;
    let near = camera[14][0];
    let far = camera[14][1];
    let extent = view.width < 32 || view.height < 32 || view.width > 3840 || view.height > 2160;
    let projection = near <= 0.0
        || far <= near
        || camera[7][0] <= 0.0
        || camera[8][1] <= 0.0
        || (camera[10][2] + 1.0).abs() > 1e-5
        || camera[10][3].abs() > 1e-5
        || camera[9][3] >= 0.0;
    if extent || projection {
        return Err(Error::Scene(
            "unsupported scene extent, projection, or depth".into(),
        ));
    }
    let depth_a = (camera[9][2] + (far + near) / (far - near)).abs() > 1e-4;
    let depth_b = (camera[9][3] + 2.0 * far * near / (far - near)).abs() > 1e-4;
    if depth_a || depth_b {
        return Err(Error::Scene(
            "projection does not match conventional scene D32 depth".into(),
        ));
    }
    Ok(())
}

pub fn camera_cut(now: &Camera, previous: &Camera) -> bool {
    let mut distance2 = 0.0;
    let mut facing = 0.0;
    for row in 0..3 {
        let delta = now[11 + row][3] - previous[11 + row][3];
        distance2 += delta * delta;
        facing += now[2][row] * previous[2][row];
    }
    distance2 > 400.0 || facing < 0.5 || (now[7][0] / previous[7][0] - 1.0).abs() > 0.1
}
