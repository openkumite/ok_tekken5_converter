//! Plants that the wind bends, objects of the kind MOPT (0x36d240 in the game): each stands on a spring, pushed by a wind
//! that is the sum of a few sources (0x27f1c0). Only Moonlit Wilderness has them. Millimetres, 60 steps a second.
use crate::math::{M4, V3, add, dot, sub, unit};

/// Of Moonlit Wilderness, from the game's table at 0x473f10: which way it blows, the length of a gust, the strength.
const WIND: [(V3, f32, f32); 3] = [
    ([-0.742, 0.0, -0.669], 300.0, 0.7425),
    ([-0.043, 0.0, -0.999], 200.0, 0.675),
    ([0.742, 0.0, 0.669], 100.0, 0.3375),
];
/// Gusts that the game remembers, one a step.
const GUSTS: usize = 1024;
/// Keys a second, and in a round of 20 seconds.
pub const FPS: f32 = 30.0;
const KEYS: usize = 600;
/// Keys over which the round's start is led in from its end.
const LEAD: usize = 30;

fn times(v: V3, k: f32) -> V3 {
    v.map(|x| x * k)
}

/// How hard it blows, step by step: a walk on the Lorenz attractor.
fn gusts(steps: usize) -> Vec<f32> {
    let (mut p, dt) = ([1.0f32; 3], 0.01);
    (0..steps)
        .map(|_| {
            let [x, y, z] = p;
            p = [x + (y - x) * 10.0 * dt, y + (x * (28.0 - z) - y) * dt, z + (x * y - z * 2.6666665) * dt];
            (p[0] + 40.0) * 0.0125
        })
        .collect()
}

/// The wind at a place: gusts wander along each source's direction.
fn wind(gusts: &[f32], step: usize, at: V3) -> V3 {
    WIND.iter().fold([0.0; 3], |sum, &(way, length, strength)| {
        let way = unit(way);
        // from the line through a far point, square to the direction
        let far = dot(way, sub(times(way, 10000.0), at)).abs();
        let behind = (far / length) as usize % GUSTS;
        let gust = gusts[if behind == 0 { step } else { step + behind - GUSTS }];
        add(sum, times(way, strength * gust))
    })
}

/// The turns of a plant that stands at `m`, in its own space: a round of keys.
pub fn turns(m: &M4) -> Vec<[f32; 4]> {
    let gusts = gusts(GUSTS + 2 * (KEYS + LEAD) + 200);
    let axis = |k: usize| unit([m[4 * k], m[4 * k + 1], m[4 * k + 2]]);
    let base = [m[12], m[13], m[14]];
    let rest = add(base, times(axis(1), 100.0));
    let (mut tip, mut push, mut way) = (rest, [0.0; 3], axis(1));
    let mut ways = Vec::new();
    for step in GUSTS..gusts.len() {
        let old = tip;
        way = {
            let here = wind(&gusts, step, add(base, times(way, 1000.0)));
            let way = unit(sub(add(tip, times(push, 0.9)), base));
            tip = add(base, times(way, 100.0));
            push = add(add(sub(tip, old), times(sub(rest, tip), 0.1)), times(here, 20.0));
            way
        };
        if step >= GUSTS + 200 && step % 2 == 0 {
            ways.push([0, 1, 2].map(|k| dot(axis(k), way)));
        }
    }
    (0..=KEYS)
        .map(|k| {
            let k = k % KEYS;
            let share = (k as f32 / LEAD as f32).min(1.0);
            let d = if k < LEAD { add(times(ways[k], share), times(ways[KEYS + k], 1.0 - share)) } else { ways[k] };
            let ((sx, cx), (sz, cz)) =
                ((d[2].atan2(d[0].hypot(d[1])) / 2.0).sin_cos(), ((-d[0]).atan2(d[1]) / 2.0).sin_cos());
            [cz * sx, sz * sx, sz * cx, cz * cx] // about x, then about z
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plant_leans_with_the_wind() {
        let t = turns(&[1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 500.0, 0.0, 700.0, 1.0]);
        assert_eq!((t.len(), t[0]), (KEYS + 1, t[KEYS]));
        // where up goes: the winds blow to -x and -z together, and it never lies down
        for [x, y, z, w] in t {
            let up = [2.0 * (x * y - z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + x * w)];
            assert!(up[2] < 0.0 && up[1] > 0.3, "{up:?}");
        }
    }
}
