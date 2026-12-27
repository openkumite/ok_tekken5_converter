//! What flies about in two arenas, which the game makes by code: sparks in Burning Temple (0x2d2308) and petals in Secret
//! Garden (0x2d3250). Millimetres, 60 steps a second. The lives of each one are laid out on a round, so that it repeats.
//! shortcut: the game fades them, by age and near the camera. Here petals grow and shrink instead, as core glTF has no
//! clips for that, and sparks are always bright. Their pictures are the arenas' own.
use crate::glb::Glb;
use crate::math::{V3, add, euler_zyx, quat, sub};
use crate::nud::{Polygon, Vertex};
use crate::tim2::Picture;
use anyhow::Result;
use serde_json::json;
use std::collections::HashMap;
use std::f32::consts::TAU;

const FPS: f32 = 30.0;

/// One moment of a flake: place, angles, size.
type Moment = (V3, V3, f32);
const GONE: Moment = ([0.0, -1000.0, 0.0], [0.0; 3], 0.0);

/// Equal dice every time, 0 to 1.
struct Dice(u32);
impl Dice {
    fn roll(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1103515245).wrapping_add(12345);
        (self.0 >> 16 & 0x7fff) as f32 / 32767.0
    }
    fn from(&mut self, low: f32, more: f32) -> f32 {
        self.roll() * more + low
    }
}

fn times(v: V3, k: f32) -> V3 {
    v.map(|x| x * k)
}

/// Fills a round with lives, from a step of its own on. `life` gets the step it starts at and the steps that are left.
fn round(steps: usize, dice: &mut Dice, mut life: impl FnMut(&mut Dice, usize, usize) -> Vec<Moment>) -> Vec<Moment> {
    let (first, mut out, mut t) = (dice.from(0.0, steps as f32) as usize, vec![GONE; steps], 0);
    while t < steps {
        let l = life(dice, first + t, steps - t);
        if l.is_empty() || l.len() > steps - t {
            break;
        }
        for (k, m) in l.iter().enumerate() {
            out[(first + t + k) % steps] = *m;
        }
        t += l.len();
    }
    out
}

fn spark(dice: &mut Dice) -> Vec<Moment> {
    let mut at = [dice.from(-5500.0, 11000.0), dice.from(3500.0, 8000.0), dice.from(-5500.0, 11000.0)];
    let mut go = [dice.from(-64.0, 128.0), dice.from(-4.0, 8.0), dice.from(-64.0, 128.0)];
    let mut out = Vec::new();
    while at[1] >= 0.0 {
        out.push((at, [0.0; 3], 1.0));
        at = add(at, go);
        go[1] -= 0.5;
    }
    out
}

/// Three groups come from three sides, and a wind whirls them about a point that wanders over the ring.
fn petal(dice: &mut Dice, group: usize, phase: f32, start: usize, left: usize) -> Vec<Moment> {
    let mut d = |low: f32, more: f32| dice.from(low, more);
    let (mut at, mut go) = match group % 6 {
        0 | 1 | 4 => (
            [d(15200.0, 4000.0), d(5500.0, 2000.0), d(2000.0, 18000.0)],
            [d(-33.3, -83.3), d(-50.0, 66.7), d(-33.3, 91.7)],
        ),
        3 => (
            [d(-6000.0, 12000.0), d(6000.0, 1500.0), d(-12000.0, 2500.0)],
            [d(0.0, -6.67), d(-50.0, 50.0), d(-16.7, -66.7)],
        ),
        _ => (
            [d(-12000.0, 3000.0), d(4000.0, 1800.0), d(-7000.0, 20000.0)],
            [d(-33.3, 66.7), d(-41.7, 66.7), d(-16.7, 33.3)],
        ),
    };
    let mut turn = [d(0.0, 65536.0), 0.0, d(0.0, 65536.0)];
    let mut spin = [d(192.0, 160.0), 0.0, d(256.0, 80.0)];
    let mut light = 1.0 / d(0.004, 0.0028);
    let (mut lasts, mut bright) = (d(360.0, 720.0).min(left as f32 - 40.0) as i32, 0.0f32);
    let (mut lies, mut ends) = (None, None);
    let mut out = Vec::new();
    while lasts > 0 && ends != Some(0) {
        let sin = |per_step: usize| ((start + out.len()) * per_step % 65536) as f32 * TAU / 65536.0;
        bright = match &mut ends {
            Some(n) => {
                *n -= 1;
                bright * 0.86
            }
            None => (bright + 1.0 / 480.0).min(1.0),
        };
        let mut rub = 0.0;
        if at[1] <= 25.0 {
            if go[0].abs().max(go[2].abs()) < 10.0 {
                turn = times(turn, 0.5);
                ends = ends.or(Some(15));
            } else {
                turn = add(turn, spin);
                if at[1] < 25.0 {
                    go[1] *= -0.125;
                }
            }
            at[1] = 25.0;
            rub = 1.0 / 1200.0;
            let n = lies.get_or_insert_with(|| dice.from(120.0, 300.0) as i32);
            *n -= 1;
            if *n <= 0 {
                ends = ends.or(Some(15));
            }
        } else {
            turn = add(turn, spin);
        }
        // the wind
        let middle = [2700.0 * (sin(32).sin() + sin(64).sin()), 0.0, 4000.0 * sin(32).sin() + 2000.0];
        let off = sub(at, middle);
        let wave = (sin(512) + phase).sin();
        let whirl = 133.333 * ((1.0 - wave * wave) * 0.2 + 0.2 + wave * 0.3 + 0.5);
        let far = off[0].abs().max(off[1].abs() * 0.4).max(off[2].abs()).max(1.0);
        let calm = ((far.clamp(1500.0, 4000.0) - 1500.0) * 0.00018 + 0.65).powi(2);
        let side = match (off[0] >= 0.0, off[2] >= 0.0) {
            (true, true) => [-20.0, 0.667, -18.33],
            (false, true) => [-18.33, 1.5, 20.0],
            (false, false) => [20.0, -1.333, 20.0],
            (true, false) => [18.33, 2.167, -21.67],
        };
        // across the way to the middle, and somewhat inwards
        let round = [0.3 * off[2] - 0.7 * off[0], 0.0, -0.3 * off[0] - 0.7 * off[2]].map(|x| x / far * whirl);
        let wind = times(add(add(side, round), [0.0, (wave * 0.1 + 0.4) * 16.667, 0.0]), 0.8 / calm);
        let pull: V3 = std::array::from_fn(|k| (wind[k] - go[k]) / 2400.0 - if k == 1 { 0.0 } else { go[k] * rub });
        go = add(add(go, times(pull, light)), [0.0, -1.5556, 0.0]);
        at = add(at, go);
        light *= 0.998;
        lasts -= 1;
        if lasts == 0 && ends.is_none() {
            (lasts, ends) = (16, Some(15));
        }
        // half as bright covers as much as half the area
        out.push((at, turn.map(|a| a * TAU / 65536.0), bright.sqrt()));
        spin[1] = 0.0;
    }
    out
}

/// The petals' colours, and their sizes.
const PETALS: [([f32; 3], f32); 16] = [
    ([1.0, 0.4, 0.65], 1.0),
    ([1.0, 0.5, 0.9], 0.8),
    ([0.95, 0.65, 0.8], 1.1),
    ([0.4, 0.0, 0.75], 1.0),
    ([1.0, 0.98, 0.9], 0.9),
    ([1.0, 0.6, 0.75], 1.0),
    ([0.6, 0.45, 0.8], 1.1),
    ([1.0, 0.7, 0.9], 1.0),
    ([1.0, 0.3, 0.35], 1.0),
    ([1.0, 0.35, 0.9], 1.2),
    ([1.0, 0.85, 0.95], 1.0),
    ([1.0, 0.2, 0.3], 0.8),
    ([1.0, 0.98, 0.9], 1.0),
    ([0.93, 0.28, 0.4], 0.9),
    ([0.6, 0.3, 0.95], 1.2),
    ([1.0, 0.6, 0.85], 1.0),
];

/// Adds the arena's flakes, if it has any, and returns the node over them.
pub fn add_to(g: &mut Glb, arena: u32, pics: &HashMap<u32, Picture>) -> Result<Option<usize>> {
    let (name, texture, count, steps) = match arena {
        1 => ("sparks", 0x1002019a, 360, 1024),
        7 => ("petals", 0x100201c3, 90, 2048),
        _ => return Ok(None),
    };
    let mut dice = Dice(5);
    let (mut nodes, mut places, mut turns, mut sizes) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for i in 0..count {
        // the game draws petals the larger the farther they are; this is for about 5 metres
        let (color, size) = if arena == 1 {
            ([1.0, 0.9, 0.8], 80.0)
        } else {
            (PETALS[i % 16].0.map(|c| c * 1.2), PETALS[i % 16].1 * 25.0 * 0.8 * 2.2)
        };
        let color = [color[0], color[1], color[2], 1.0].map(|c| (c * 128.0) as u8);
        let v = |x: f32, y: f32| Vertex {
            pos: [(x - 0.5) * size, (0.5 - y) * size, 0.0],
            nrm: [0.0, 0.0, 1.0],
            uv: [x, y],
            color,
            ..Default::default()
        };
        let p = Polygon {
            texture,
            alpha: 0x44,
            clamp: 5,
            colored: true,
            strips: vec![vec![v(0.0, 0.0), v(0.0, 1.0), v(1.0, 0.0), v(1.0, 1.0)]],
            ..Default::default()
        };
        let Some(mesh) = g.mesh(name, &[&p], pics, true)?.0 else { return Ok(None) };
        let mut moments = if arena == 1 {
            round(steps, &mut dice, |dice, _, _| spark(dice))
        } else {
            let phase = (i / 9 * 9 * 0x1735) as f32 * TAU / 65536.0;
            round(
                steps,
                &mut dice,
                |dice, start, left| if left < 100 { Vec::new() } else { petal(dice, i, phase, start, left) },
            )
        };
        moments.push(moments[0]);
        let moments: Vec<_> = moments.into_iter().step_by(2).collect();
        let node = g.node(json!({"name": format!("{name}_{i:03}"), "mesh": mesh, "translation": moments[0].0}));
        places.push((node, moments.iter().map(|m| m.0).collect()));
        if arena == 1 {
            g.nodes[node]["extras"] = json!({"aim": "camera"});
        } else {
            turns.push((node, moments.iter().map(|m| quat(euler_zyx(m.1))).collect()));
            sizes.push((node, moments.iter().map(|m| [m.2; 3]).collect()));
        }
        nodes.push(node);
    }
    let top = g.node(json!({"name": name, "children": nodes}));
    if arena == 1 {
        // all of them turn about the ring, once a round
        turns.push((
            top,
            (0..=steps / 2)
                .map(|f| {
                    let a = -(f as f32) / steps as f32 * TAU;
                    [0.0, a.sin(), 0.0, a.cos()]
                })
                .collect(),
        ));
    }
    g.clip(name, steps / 2 + 1, FPS, &places, &turns, &sizes);
    Ok(Some(top))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn petals_come_down_inside_the_arena() {
        for i in 0..90 {
            let r = round(2048, &mut Dice(i), |dice, start, left| {
                if left < 100 { Vec::new() } else { petal(dice, i as usize, 0.0, start, left) }
            });
            assert_eq!(r.len(), 2048);
            assert!(
                r.iter().all(|(at, _, size)| (0.0..=1.0).contains(size) && at.iter().all(|x| x.abs() < 40000.0)),
                "{i}"
            );
            assert!(r.iter().filter(|m| m.2 > 0.0).count() > 1500, "{i}");
        }
        assert!(spark(&mut Dice(1)).iter().all(|m| m.0[1] >= 0.0 && m.0[1] <= 11600.0));
    }
}
