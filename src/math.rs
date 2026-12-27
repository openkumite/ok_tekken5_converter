//! Small matrix helpers. M3 is rows; M4 is glTF's column-major.
pub type V3 = [f32; 3];
pub type M3 = [[f32; 3]; 3];
pub type M4 = [f32; 16];

pub fn euler_zyx(r: V3) -> M3 {
    let ((sx, cx), (sy, cy), (sz, cz)) = (r[0].sin_cos(), r[1].sin_cos(), r[2].sin_cos());
    [
        [cz * cy, cz * sy * sx - sz * cx, cz * sy * cx + sz * sx],
        [sz * cy, sz * sy * sx + cz * cx, sz * sy * cx - cz * sx],
        [-sy, cy * sx, cy * cx],
    ]
}

pub fn quat(m: M3) -> [f32; 4] {
    let tr = m[0][0] + m[1][1] + m[2][2];
    let q = if tr > 0.0 {
        [m[2][1] - m[1][2], m[0][2] - m[2][0], m[1][0] - m[0][1], tr + 1.0]
    } else if m[0][0] > m[1][1] && m[0][0] > m[2][2] {
        [1.0 + m[0][0] - m[1][1] - m[2][2], m[0][1] + m[1][0], m[0][2] + m[2][0], m[2][1] - m[1][2]]
    } else if m[1][1] > m[2][2] {
        [m[0][1] + m[1][0], 1.0 + m[1][1] - m[0][0] - m[2][2], m[1][2] + m[2][1], m[0][2] - m[2][0]]
    } else {
        [m[0][2] + m[2][0], m[1][2] + m[2][1], 1.0 + m[2][2] - m[0][0] - m[1][1], m[1][0] - m[0][1]]
    };
    let n = q.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9);
    q.map(|x| x / n)
}

pub fn trs(t: V3, r: M3) -> M4 {
    [
        r[0][0], r[1][0], r[2][0], 0.0, r[0][1], r[1][1], r[2][1], 0.0, r[0][2], r[1][2], r[2][2], 0.0, t[0], t[1],
        t[2], 1.0,
    ]
}

pub fn mul(a: &M4, b: &M4) -> M4 {
    std::array::from_fn(|i| (0..4).map(|k| a[k * 4 + i % 4] * b[i / 4 * 4 + k]).sum())
}

/// Inverse of a rotation and translation.
pub fn inv_rigid(m: &M4) -> M4 {
    let rt = [[m[0], m[1], m[2]], [m[4], m[5], m[6]], [m[8], m[9], m[10]]];
    trs(rt.map(|r| -(r[0] * m[12] + r[1] * m[13] + r[2] * m[14])), rt)
}

/// Inverse of any placement, sizes included.
pub fn inv(m: &M4) -> M4 {
    let c = [[m[0], m[1], m[2]], [m[4], m[5], m[6]], [m[8], m[9], m[10]]];
    let k = 1.0 / dot(c[0], cross(c[1], c[2]));
    let r = [cross(c[1], c[2]), cross(c[2], c[0]), cross(c[0], c[1])].map(|v| v.map(|x| x * k));
    trs(r.map(|v| -dot(v, [m[12], m[13], m[14]])), r)
}

pub fn mul3(a: M3, b: M3) -> M3 {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}
pub fn transpose(m: M3) -> M3 {
    std::array::from_fn(|i| std::array::from_fn(|j| m[j][i]))
}
pub fn apply(m: M3, t: V3, p: V3) -> V3 {
    std::array::from_fn(|i| dot(m[i], p) + t[i])
}
pub fn add(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] + b[i])
}
pub fn sub(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] - b[i])
}
pub fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
pub fn unit(a: V3) -> V3 {
    let l = dot(a, a).sqrt().max(1e-9);
    a.map(|x| x / l)
}
