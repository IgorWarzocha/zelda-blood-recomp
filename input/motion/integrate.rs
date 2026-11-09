//! Gyro integration with a gravity correction while the controller is not accelerating.

pub fn align(orientation: &mut [[f64; 3]; 3], acc: [f64; 3]) {
    let length = norm(acc);
    let mut up = [0.0, 0.0, 1.0];
    let mut x = [1.0, 0.0, 0.0];
    if length > 0.5 {
        for axis in 0..3 {
            up[axis] = -acc[axis] / length;
        }
    }
    if up[0].abs() > 0.9 {
        x = [0.0, 1.0, 0.0];
    }
    orientation[2] = up;
    orientation[0] = x;
    orthonormalize(orientation);
}

pub fn integrate(orientation: &mut [[f64; 3]; 3], gyro: [f64; 3], acc: [f64; 3], dt: f64) {
    let mut rate = gyro;
    let length = norm(acc);
    if (length - 1.0).abs() < 0.15 {
        let measured = [acc[0] / length, acc[1] / length, acc[2] / length];
        let estimated = [-orientation[2][0], -orientation[2][1], -orientation[2][2]];
        let error = cross(measured, estimated);
        for axis in 0..3 {
            rate[axis] += 0.5 * error[axis];
        }
    }
    let speed = norm(rate);
    let theta = speed * dt;
    if theta < 1e-12 {
        return;
    }
    let axis = [rate[0] / speed, rate[1] / speed, rate[2] / speed];
    let sine = theta.sin();
    let complement = 1.0 - theta.cos();
    let skew = [
        [0.0, -axis[2], axis[1]],
        [axis[2], 0.0, -axis[0]],
        [-axis[1], axis[0], 0.0],
    ];
    let mut spin = [[0.0; 3]; 3];
    for row in 0..3 {
        for col in 0..3 {
            let mut product = 0.0;
            for mid in 0..3 {
                product += skew[row][mid] * skew[mid][col];
            }
            spin[row][col] =
                if row == col { 1.0 } else { 0.0 } + sine * skew[row][col] + complement * product;
        }
    }
    let previous = *orientation;
    for row in 0..3 {
        for col in 0..3 {
            orientation[row][col] = (0..3).map(|mid| previous[row][mid] * spin[mid][col]).sum();
        }
    }
    orthonormalize(orientation);
}

fn orthonormalize(orientation: &mut [[f64; 3]; 3]) {
    let up = norm(orientation[2]);
    for axis in 0..3 {
        orientation[2][axis] /= up;
    }
    let dot = (0..3)
        .map(|axis| orientation[0][axis] * orientation[2][axis])
        .sum::<f64>();
    for axis in 0..3 {
        orientation[0][axis] -= dot * orientation[2][axis];
    }
    let right = norm(orientation[0]);
    for axis in 0..3 {
        orientation[0][axis] /= right;
    }
    orientation[1] = cross(orientation[2], orientation[0]);
}

fn norm(value: [f64; 3]) -> f64 {
    (value[0] * value[0] + value[1] * value[1] + value[2] * value[2]).sqrt()
}

fn cross(left: [f64; 3], right: [f64; 3]) -> [f64; 3] {
    [
        left[1] * right[2] - left[2] * right[1],
        left[2] * right[0] - left[0] * right[2],
        left[0] * right[1] - left[1] * right[0],
    ]
}
