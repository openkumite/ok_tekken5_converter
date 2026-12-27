//! The game's helper bones (file bones 31..=54: collar, shoulder, twist, elbow, hip and knee helpers), which no motion
//! moves: 0x2b9470 sets them from the main bones every frame. Matrices here are the game's: rows 0..3 are the bone's
//! axes and row 3 its place, in the parent's space (the same 16 numbers as glTF's column-major matrix).
use crate::math::{M3, V3, add, cross, dot, euler_zyx, mul3, sub, transpose, trs, unit};
use crate::skeleton::Bone;

pub type Mat = [[f32; 4]; 4];
type Q = [f32; 4];
/// The helpers end here.
pub const END: usize = 55;

/// Helpers whose place the game takes from a limb: (helper, limb bone). They hang from it in our files, so that only their
/// turns need keys.
const FOLLOW: [(usize, usize); 8] = [(37, 8), (38, 9), (39, 9), (43, 12), (44, 13), (45, 13), (48, 15), (52, 18)];

/// Twins that the game sets to a whole copy of a main bone before the helpers (0x2ff6b8): neck, head (it carries the face),
/// upper arms (placed at the elbow) and shins.
const TWINS: [(usize, usize); 8] = [(23, 5), (24, 6), (25, 6), (26, 6), (27, 8), (28, 12), (29, 16), (30, 19)];

fn v3(r: [f32; 4]) -> V3 {
    [r[0], r[1], r[2]]
}
fn row(v: V3) -> [f32; 4] {
    [v[0], v[1], v[2], 0.0]
}
fn times(v: V3, k: f32) -> V3 {
    v.map(|x| x * k)
}
fn point(m: &Mat, p: V3) -> V3 {
    std::array::from_fn(|j| p[0] * m[0][j] + p[1] * m[1][j] + p[2] * m[2][j] + m[3][j])
}
fn turns(m: &Mat, v: V3) -> V3 {
    std::array::from_fn(|j| v[0] * m[0][j] + v[1] * m[1][j] + v[2] * m[2][j])
}
/// x along `x`, z as near to `up` as it can be. The place stays.
fn frame(m: &mut Mat, x: V3, up: V3) {
    let z = unit(sub(up, times(x, dot(up, x))));
    (m[0], m[1], m[2]) = (row(x), row(cross(z, x)), row(z));
}
fn aim(m: &mut Mat, target: V3, up: V3) {
    frame(m, unit(sub(target, v3(m[3]))), up);
}
fn qmul(p: Q, q: Q) -> Q {
    let v = cross(v3(p), v3(q));
    [
        v[0] + p[3] * q[0] + q[3] * p[0],
        v[1] + p[3] * q[1] + q[3] * p[1],
        v[2] + p[3] * q[2] + q[3] * p[2],
        p[3] * q[3] - dot(v3(p), v3(q)),
    ]
}
fn axis_angle(a: V3, t: f32) -> Q {
    let (s, c) = (t / 2.0).sin_cos();
    [a[0] * s, a[1] * s, a[2] * s, c]
}
fn acos(x: f32) -> f32 {
    x.clamp(-1.0, 1.0).acos()
}
/// Sets the axes from a quaternion.
fn set_quat(m: &mut Mat, [x, y, z, w]: Q) {
    m[0] = [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + z * w), 2.0 * (x * z - y * w), 0.0];
    m[1] = [2.0 * (x * y - z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + x * w), 0.0];
    m[2] = [2.0 * (x * z + y * w), 2.0 * (y * z - x * w), 1.0 - 2.0 * (x * x + y * y), 0.0];
}
/// The five numbers `solve` wants from a model's SPLJNT section.
pub fn params(d: &[u8]) -> anyhow::Result<[f32; 5]> {
    if !d.starts_with(b"TK5 SPLJNT") {
        anyhow::bail!("not a SPLJNT section");
    }
    let f = |o| crate::archive::u32_at(d, o).map(f32::from_bits);
    Ok([f(0x10)?, f(0x14)?, f(0x18)?, f(0x1c)?, f(0x20)?])
}
/// glTF's column-major numbers as the game's rows.
pub fn rows(m: crate::math::M4) -> Mat {
    std::array::from_fn(|i| std::array::from_fn(|j| m[4 * i + j]))
}
fn set_turn_z(m: &mut Mat, a: f32) {
    let (s, c) = a.sin_cos();
    (m[0], m[1], m[2]) = ([c, s, 0.0, 0.0], [-s, c, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]);
}
fn slerp(a: Q, b: Q, t: f32) -> Q {
    let c: f32 = (0..4).map(|i| a[i] * b[i]).sum();
    let th = acos(c.abs());
    if th < 1e-5 {
        return a;
    }
    let (k0, k1) = (((1.0 - t) * th).sin() / th.sin(), (t * th).sin() * c.signum() / th.sin());
    std::array::from_fn(|i| a[i] * k0 + b[i] * k1)
}

/// The place 0.8 / 3 of a forearm's length down the upper arm, with the collar kept above or below `limit` (radians).
fn arm_point(l: &[Mat], collar: usize, limit: f32, upper: bool, side: f32) -> V3 {
    let mut v = v3(l[collar][0]);
    let a = v[1].atan2(side * v[2]);
    if if upper { a > limit } else { a < limit } {
        let r = v[1].hypot(v[2]);
        (v[1], v[2]) = (limit.sin() * r, side * limit.cos() * r);
    }
    let mut m = l[collar];
    frame(&mut m, v, v3(l[collar][2]));
    let arm = &l[collar + 1];
    add(point(&m, v3(arm[3])), times(turns(&m, v3(arm[0])), l[collar + 2][3][0] * 0.8 / 3.0))
}

/// The twist of the shoulder's helper: the shortest turn from its rest frame (-90 degrees about X, then `rest` about Z) to
/// the upper arm, blended to the other way round when the arm points back.
fn upper_twist(arm: &Mat, rest: f32, side: f32) -> Q {
    let (h, k) = (std::f32::consts::FRAC_1_SQRT_2, rest / 2.0);
    let base = qmul([0.0, 0.0, k.sin(), k.cos()], [-h, 0.0, 0.0, h]);
    let mut fp = Mat::default();
    set_quat(&mut fp, base);
    let (x, fx) = (v3(arm[0]), v3(fp[0]));
    let d = dot(fx, x);
    let ax = unit(cross(fx, x));
    let q = qmul(axis_angle(ax, acos(d)), base);
    if d >= 0.0 {
        return q;
    }
    let back = qmul(qmul(axis_angle(ax, -acos(-d)), base), [0.0, 0.0, 1.0, 0.0]);
    slerp(back, q, (1.88491 * (1.0 + side * dot(x, v3(fp[2])))).min(1.0))
}

/// The forearm turned by the hand's twist alone.
fn hand_twist(hand: &Mat, forearm: &Mat) -> Mat {
    let h = std::f32::consts::FRAC_1_SQRT_2;
    let x = v3(hand[0]);
    let q = qmul(axis_angle(unit(cross([1.0, 0.0, 0.0], x)), acos(x[0])), [h, 0.0, 0.0, h]);
    let mut fp = Mat::default();
    set_quat(&mut fp, q);
    // what is left of the hand's turn without the bend, laid on the forearm
    let mut out = *forearm;
    for i in 0..3 {
        out[i] = row(turns(forearm, std::array::from_fn(|j| dot(v3(hand[i]), v3(fp[j])))));
    }
    out
}

/// Sets the helpers in `l` (the local matrices by file bone) from the main bones. `params` is the model's "TK5 SPLJNT"
/// section: +0x10 / +0x14 the collar's limits in degrees, +0x18.. how far the chest helpers' aim point is held back.
/// shortcut: the section's last two values also squeeze bones 31 and 33 along x when the arm is up (some costumes only);
/// add a scale track if a shoulder looks too long.
pub fn solve(l: &mut [Mat], params: &[f32; 5]) {
    let [upper, lower, past, reach, lift] = *params;
    let (y, down) = ([0.0, 1.0, 0.0], [0.0, -1.0, 0.0]);
    // (collar, sign of its z, aim's up, helpers: chest low, chest high, collar, shoulder .. elbow)
    for (c, side, up, low, high, aimed, twist) in [(7, -1.0, down, 31, 32, 35, 36), (11, 1.0, y, 33, 34, 41, 42)] {
        let (arm, fore, hand) = (c + 1, c + 2, c + 3);
        let shoulder = point(&l[c], v3(l[arm][3]));
        aim(&mut l[aimed], shoulder, y);
        let p = arm_point(l, c, upper.to_radians(), true, side);
        aim(&mut l[high], p, up);
        let mut p = arm_point(l, c, lower.to_radians(), false, side);
        if p[1] > 0.0 {
            p[1] *= lift;
        }
        if p[0] > reach {
            p[0] = (p[0] - reach) * past + reach;
        }
        aim(&mut l[low], p, up);
        let q = upper_twist(&l[arm], (-side * 70.0).to_radians(), side);
        set_quat(&mut l[twist], q);
        let (x, z) = (v3(l[arm][0]), add(v3(l[arm][2]), v3(l[twist][2])));
        frame(&mut l[twist + 1], x, z);
        let bend = -0.5 * l[fore][0][1].atan2(l[fore][0][0]);
        set_turn_z(&mut l[twist + 4], bend);
        l[twist + 3] = hand_twist(&l[hand], &l[fore]);
        let (x, z) = (v3(l[fore][0]), add(v3(l[fore][2]), v3(l[twist + 3][2])));
        frame(&mut l[twist + 2], x, z);
    }
    for (thigh, h) in [(15, 47), (18, 51)] {
        let x = v3(l[thigh][0]);
        let (ax, a) = (unit(cross([1.0, 0.0, 0.0], x)), acos(x[0]));
        set_quat(&mut l[h], axis_angle(ax, a));
        set_quat(&mut l[h + 3], axis_angle(ax, a / 2.0));
        let z = add(v3(l[thigh][2]), v3(l[h][2]));
        frame(&mut l[h + 1], x, z);
        let bend = -0.5 * l[thigh + 1][0][1].atan2(l[thigh + 1][0][0]);
        set_turn_z(&mut l[h + 2], bend);
    }
}

/// The skeleton as our files have it: the same bind pose, with the twins and some helpers hung from the limb they follow.
pub fn rehang(bones: &[Bone]) -> Vec<Bone> {
    let mut out = bones.to_vec();
    if bones.len() >= END {
        let w = crate::skeleton::world(bones);
        for (h, limb) in FOLLOW.into_iter().chain(TWINS) {
            let l = crate::math::mul(&crate::math::inv_rigid(&w[limb]), &w[h]);
            let turn = std::array::from_fn(|i| std::array::from_fn(|j| l[4 * j + i]));
            out[h] =
                Bone { parent: Some(limb), t: [l[12], l[13], l[14]], r: bones[h].r, size: [1.0; 3], turn: Some(turn) };
        }
    }
    out
}

/// The helpers' turns (as `rehang` hangs them) when the main bones have `turns` (file bone, turn).
pub fn turns_for(bones: &[Bone], turns: &[(usize, M3)], params: &[f32; 5]) -> Vec<(usize, M3)> {
    if bones.len() < END {
        return Vec::new();
    }
    let mut l: Vec<Mat> = bones[..END].iter().map(|b| rows(trs(b.t, euler_zyx(b.r)))).collect();
    for &(b, r) in turns {
        l[b] = rows(trs(bones[b].t, r));
    }
    solve(&mut l, params);
    let turn = |m: &Mat| -> M3 { std::array::from_fn(|i| std::array::from_fn(|j| m[j][i])) };
    (31..END)
        .map(|h| {
            let r = turn(&l[h]);
            (h, FOLLOW.iter().find(|f| f.0 == h).map_or(r, |f| mul3(transpose(turn(&l[f.1])), r)))
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Bend one main bone: its twin must turn with it, as in the game.
    #[test]
    fn twins_follow() {
        let mut bones: Vec<Bone> = (0..END)
            .map(|i| Bone {
                parent: i.min(20).checked_sub(1),
                t: [10.0, 0.0, 0.0],
                r: [0.1, 0.2, 0.3],
                size: [1.0; 3],
                turn: None,
            })
            .collect();
        for (h, limb) in TWINS {
            bones[h].parent = bones[limb].parent; // a twin is its limb's brother
        }
        let mut hung = rehang(&bones);
        let near = |a: &[Bone], b: &[Bone]| {
            let (a, b) = (skeleton::world(a), skeleton::world(b));
            TWINS.iter().all(|&(h, _)| a[h].iter().zip(&b[h]).all(|(x, y)| (x - y).abs() < 0.01))
        };
        assert!(near(&bones, &hung));
        for (h, limb) in TWINS {
            for b in [&mut bones, &mut hung] {
                b[limb].turn = Some(euler_zyx([1.0, 0.5, 0.2]));
            }
            bones[h].turn = bones[limb].turn;
        }
        assert!(near(&bones, &hung));
    }

    use crate::{archive, math, skeleton};

    /// In the bind pose the solver must give the turns the artists saved. Needs the disc: T5_DISC=<disc image> cargo test
    #[test]
    fn bind_pose() {
        let Some(iso) = std::env::var_os("T5_DISC") else { return };
        let disc = ok_converter_common::disc::Disc::open_path(iso.as_ref()).unwrap();
        let disc = archive::Disc::open(disc.data().unwrap()).unwrap();
        let mut worst = vec![(0.0f32, 0u32); END];
        let mut sum = vec![0.0f32; END];
        for id in (240..=1109).step_by(11) {
            let d = disc.read(id).unwrap().unwrap();
            let s = archive::sections(&d).unwrap();
            let bones = skeleton::parse(s[3]).unwrap();
            if bones.len() < END {
                continue;
            }
            let bind: Vec<Mat> = bones.iter().map(|b| rows(math::trs(b.t, math::euler_zyx(b.r)))).collect();
            let mut l = bind.clone();
            solve(&mut l, &params(s[8]).unwrap());
            for b in 31..END {
                let worst_axis =
                    (0..3).map(|i| acos(dot(v3(l[b][i]), v3(bind[b][i]))).to_degrees()).fold(0.0, f32::max);
                sum[b] += worst_axis / 80.0;
                if worst_axis > worst[b].0 {
                    worst[b] = (worst_axis, id);
                }
            }
        }
        for b in 31..END {
            println!("{b}: mean {:.1}, worst {:.1} degrees in {}", sum[b], worst[b].0, worst[b].1);
        }
    }
}
