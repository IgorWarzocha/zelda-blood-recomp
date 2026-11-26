//! Gyro integration with a gravity correction while the controller is not accelerating.
//!
//! The 0.15 g gate and the 0.5 rate gain are the guest correction. `ahrs` 0.8
//! Mahony and Madgwick correct every non-zero sample through a quaternion and
//! have no accelerometer reset, so they do not replace this step. glam supplies
//! the vectors, the Rodrigues increment and the basis rebuild.

use glam::{DMat3, DVec3};

pub fn align(orientation: &mut DMat3, acc: DVec3) {
    let length = acc.length();
    let mut up = DVec3::Z;
    let mut x = DVec3::X;
    if length > 0.5 {
        up = -acc / length;
    }
    if up.x.abs() > 0.9 {
        x = DVec3::Y;
    }
    *orientation = orthonormalize(DMat3::from_rows(x, DVec3::ZERO, up));
}

pub fn integrate(orientation: &mut DMat3, gyro: DVec3, acc: DVec3, dt: f64) {
    let mut rate = gyro;
    let length = acc.length();
    if (length - 1.0).abs() < 0.15 {
        let measured = acc / length;
        rate += measured.cross(-row_z(orientation)) * 0.5;
    }
    let speed = rate.length();
    let theta = speed * dt;
    if theta < 1e-12 {
        return;
    }
    let spin = DMat3::from_axis_angle(rate / speed, theta);
    *orientation = orthonormalize(*orientation * spin);
}

fn orthonormalize(orientation: DMat3) -> DMat3 {
    let up = row_z(&orientation).normalize();
    let x = row_x(&orientation);
    let right = (x - up * x.dot(up)).normalize();
    DMat3::from_rows(right, up.cross(right), up)
}

fn row_x(orientation: &DMat3) -> DVec3 {
    DVec3::new(
        orientation.x_axis.x,
        orientation.y_axis.x,
        orientation.z_axis.x,
    )
}

fn row_z(orientation: &DMat3) -> DVec3 {
    DVec3::new(
        orientation.x_axis.z,
        orientation.y_axis.z,
        orientation.z_axis.z,
    )
}
