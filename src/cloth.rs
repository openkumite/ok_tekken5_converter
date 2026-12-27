//! Hair, skirts, sashes and tails: the bones from 111 on, which no motion moves. The game swings them every frame
//! (0x3006e8), and so do we, into the clips.
//!
//! The material file's OPTINFO block gives the joints (id, bone), parents first; the model's section 13 gives their settings:
//! "MOP" and a version byte, then the body shapes (u32 0, u32 type, u32 bone, turn, place, radii as 3 x f32 and 1.0 each),
//! -1, the joints (u32 0, 11 x f32, u16 flags, u16 id, u32 n, n x u32 shape) and -2. Millimetres and radians.
use crate::archive::u32_at;
use crate::math::{M3, M4, V3, add, cross, dot, euler_zyx, inv_rigid, mul, mul3, sub, transpose, trs, unit};
use crate::skeleton::{Bone, world};
use anyhow::{Result, bail};

/// How far along the bone the point is that carries its swing.
const FAR: f32 = 1000.0;
/// Frames to come to rest before a clip starts.
const SETTLE: usize = 180;
/// Frames over which a repeated motion's start is led in from its end.
const LEAD: usize = 15;

struct Shape {
    kind: u32,
    /// The bone it sits on; for a string (kind 5) the joint at its other end.
    on: usize,
    place: M4,
    size: V3,
}

struct Joint {
    bone: usize,
    parent: usize,
    drop: f32,
    keep: f32,
    stiff: f32,
    length: f32,
    /// About y and z: the high and the low limit, or 1 / half the range and the middle (`flags` 1).
    limits: [f32; 4],
    flags: u32,
    shapes: Vec<usize>,
}

pub struct Cloth {
    joints: Vec<Joint>,
    shapes: Vec<Shape>,
}

#[derive(Clone, Default)]
struct Swing {
    /// Where the far point was a frame ago.
    last: V3,
    push: V3,
}

fn times(v: V3, k: f32) -> V3 {
    v.map(|x| x * k)
}
fn turned(m: &M4, v: V3) -> V3 {
    std::array::from_fn(|i| m[i] * v[0] + m[4 + i] * v[1] + m[8 + i] * v[2])
}
fn place(m: &M4) -> V3 {
    [m[12], m[13], m[14]]
}
fn point(m: &M4, v: V3) -> V3 {
    add(turned(m, v), place(m))
}
/// The point `d` along the bone, its x axis.
fn along(m: &M4, d: f32) -> V3 {
    point(m, [d, 0.0, 0.0])
}

/// From `a` to `b`: the axes between theirs, made square again.
fn blend(a: M3, b: M3, k: f32) -> M3 {
    let (a, b) = (transpose(a), transpose(b));
    let x = unit(add(times(a[0], 1.0 - k), times(b[0], k)));
    let y = add(times(a[1], 1.0 - k), times(b[1], k));
    let y = unit(sub(y, times(x, dot(x, y))));
    transpose([x, y, cross(x, y)])
}

impl Shape {
    /// The nearest place outside for a point inside, but for 5% of the way.
    fn out(&self, w: &[M4], p: V3) -> Option<V3> {
        let m = mul(&w[self.on], &self.place);
        let mut u = point(&inv_rigid(&m), p);
        for k in 0..3 {
            u[k] /= self.size[k];
        }
        let mut n = u;
        match self.kind {
            1 => {}                              // ellipsoid
            2 if u[1].abs() < 0.5 => n[1] = 0.0, // cylinder about y
            4 if u[1] >= 0.0 => {}               // upper half of an ellipsoid
            _ => return None,                    // shortcut: no costume has a box (3); add it if another disc does
        }
        let r = dot(n, n).sqrt();
        if r >= 1.0 {
            return None;
        }
        let moved = add(u, times(unit(n), (1.0 - r) * 0.95));
        Some(point(&m, std::array::from_fn(|k| moved[k] * self.size[k])))
    }
}

impl Cloth {
    /// `ids` are the joints' (id, bone).
    pub fn parse(d: &[u8], ids: &[(u32, usize)], bones: &[Bone]) -> Result<Self> {
        let mut joints = Vec::new();
        // four of Jin's hang from nothing: the game leaves them alone
        let ids: Vec<_> = ids.iter().filter_map(|&(id, bone)| Some((id, bone, bones.get(bone)?.parent?))).collect();
        for &(_, bone, parent) in &ids {
            // the game's settings for a joint without its own
            joints.push(Joint {
                bone,
                parent,
                drop: 5.0,
                keep: 0.987_654,
                stiff: 0.032_258,
                length: 100.0,
                limits: [0.0; 4],
                flags: 0,
                shapes: Vec::new(),
            });
        }
        let mut shapes = Vec::new();
        let head = u32_at(d, 0)?;
        if head & 0xff_ffff != 0x50_4f4d {
            return Ok(Cloth { joints, shapes }); // costumes without settings hold a -1
        }
        let version = head >> 24;
        let float = |o: usize| u32_at(d, o).map(f32::from_bits);
        let v3 = |o: usize| -> Result<V3> { Ok([float(o)?, float(o + 4)?, float(o + 8)?]) };
        let find = |id: u32| ids.iter().position(|j| j.0 == id);
        let mut p = 4;
        while u32_at(d, p)? == 0 {
            let (kind, on) = (u32_at(d, p + 4)?, u32_at(d, p + 8)?);
            let on = if kind == 5 && version > 2 { find(on).unwrap_or(0) } else { on as usize };
            shapes.push(Shape { kind, on, place: trs(v3(p + 28)?, euler_zyx(v3(p + 12)?)), size: v3(p + 44)? });
            p += 60;
        }
        p += 4;
        while u32_at(d, p)? == 0 {
            let (tail, n) = (u32_at(d, p + 48)?, u32_at(d, p + 52)? as usize);
            if n > shapes.len() * 4 + 64 {
                bail!("a joint with {n} shapes");
            }
            if let Some(j) = find(tail >> 16).map(|i| &mut joints[i]) {
                (j.drop, j.keep, j.stiff, j.length) = (float(p + 4)?, float(p + 8)?, float(p + 12)?, float(p + 16)?);
                j.limits = [float(p + 20)?, float(p + 24)?, float(p + 28)?, float(p + 32)?];
                j.flags = tail & 0xff;
                for i in 0..n {
                    j.shapes.extend(Some(u32_at(d, p + 56 + 4 * i)? as usize).filter(|&s| {
                        shapes.get(s).is_some_and(|s| s.on < if s.kind == 5 { ids.len() } else { bones.len() })
                    }));
                }
            }
            p += 56 + 4 * n;
        }
        Ok(Cloth { joints, shapes })
    }

    /// Every joint's (bone, a turn a frame) while the other bones have `poses` and the first `places`.
    /// A motion that `repeats` (its last frame is its first) is entered as if it had run for a while, and closes.
    /// shortcut: no wind and no stretch along the bone (7 joints, 8% at most); add them if a stage's wind is wanted.
    pub fn swing(
        &self,
        bones: &[Bone],
        places: &[V3],
        poses: &[Vec<(usize, M3)>],
        repeats: bool,
    ) -> Vec<(usize, Vec<M3>)> {
        let mut out: Vec<_> = self.joints.iter().map(|j| (j.bone, Vec::with_capacity(poses.len()))).collect();
        if self.joints.is_empty() || poses.is_empty() {
            return out;
        }
        let mut loose = vec![false; bones.len()];
        self.joints.iter().for_each(|j| loose[j.bone] = true);
        let mut bones = bones.to_vec();
        let mut w: Vec<M4> = Vec::new();
        let mut state = vec![Swing::default(); self.joints.len()];
        let n = poses.len();
        let repeats = repeats && n > 2 * LEAD;
        let mut order = vec![0; SETTLE];
        if repeats {
            order.extend((0..(2 * SETTLE).div_ceil(n) * (n - 1)).map(|f| f % (n - 1)));
        }
        let warm = order.len();
        order.extend(0..n);
        if repeats {
            order.extend(1..LEAD);
        }
        for (at, f) in order.into_iter().enumerate() {
            bones[0].t = places[f];
            for &(b, r) in &poses[f] {
                bones[b].turn = Some(r);
            }
            if w.is_empty() {
                w = world(&bones);
                for (j, s) in self.joints.iter().zip(&mut state) {
                    s.last = along(&w[j.bone], FAR);
                }
            }
            // the strands stay where they were until their own step
            for (i, b) in bones.iter().enumerate().filter(|(i, _)| !loose[*i]) {
                let l = trs(b.t, b.matrix());
                w[i] = b.parent.map_or(l, |p| mul(&w[p], &l));
            }
            for (k, r) in self.step(&bones, &mut w, &mut state).into_iter().enumerate() {
                if at >= warm {
                    out[k].1.push(r);
                }
            }
        }
        if repeats {
            for (_, t) in &mut out {
                for f in 0..LEAD {
                    t[f] = blend(t[n - 1 + f], t[f], f as f32 / LEAD as f32);
                }
                t.truncate(n);
            }
        }
        out
    }

    /// One frame. Returns the joints' turns.
    fn step(&self, bones: &[Bone], w: &mut [M4], state: &mut [Swing]) -> Vec<M3> {
        let mut turns = Vec::with_capacity(self.joints.len());
        for (j, s) in self.joints.iter().zip(state.iter_mut()) {
            let rest = bones[j.bone].matrix();
            let rested = mul(&w[j.parent], &trs(bones[j.bone].t, rest));
            let (base, back) = (place(&rested), inv_rigid(&rested));
            let now = along(&w[j.bone], FAR);
            let mut goal = add(add(now, times(sub(now, s.last), j.keep)), std::mem::take(&mut s.push));
            goal[1] -= j.drop;
            goal = add(times(goal, 1.0 - j.stiff), times(along(&rested, FAR), j.stiff));
            s.last = now;
            let aim = |target: V3, limited: bool| {
                let v = turned(&back, sub(target, base));
                let mut a = [(-v[2]).atan2(v[0].hypot(v[1])), v[1].atan2(v[0])];
                if limited {
                    j.limit(&mut a);
                }
                let turn = mul3(rest, euler_zyx([0.0, a[0], a[1]]));
                (turn, mul(&w[j.parent], &trs(bones[j.bone].t, turn)))
            };
            let (mut turn, mut m) = aim(goal, true);
            let mut tip = along(&m, j.length);
            let mut hit = false;
            for q in &j.shapes {
                if let Some(p) = self.shapes[*q].out(w, tip) {
                    (tip, hit) = (p, true);
                }
            }
            if hit {
                (turn, m) = aim(tip, false);
                tip = along(&m, j.length);
                s.last = tip;
            }
            if j.flags & 8 == 0 && tip[1] < 0.0 {
                // on the floor: as far from the base as before, and level with it
                let flat = unit([tip[0] - base[0], 0.0, tip[2] - base[2]]);
                let reach = (j.length * j.length - base[1] * base[1]).abs().sqrt();
                (turn, m) = aim([base[0] + flat[0] * reach, 0.0, base[2] + flat[2] * reach], false);
                s.last = along(&m, j.length);
            }
            w[j.bone] = m;
            turns.push(turn);
        }
        // strings pull their two ends together when they are longer than size[0]
        for (i, j) in self.joints.iter().enumerate() {
            for q in j.shapes.iter().map(|&q| &self.shapes[q]).filter(|q| q.kind == 5) {
                let other = &self.joints[q.on];
                let d = sub(along(&w[other.bone], other.length), along(&w[j.bone], j.length));
                let over = dot(d, d).sqrt() - q.size[0];
                if over > 0.0 {
                    let k = (over * q.size[1] * 1e-5).min(1.0);
                    state[i].push = add(state[i].push, times(d, k * k));
                }
                state[q.on].push = sub(state[q.on].push, state[i].push);
            }
        }
        for i in (1..self.joints.len()).rev() {
            if self.joints[i].parent == self.joints[i - 1].bone {
                state[i - 1].push = add(state[i - 1].push, times(state[i].push, 0.1));
            }
        }
        for s in state {
            let l = dot(s.push, s.push).sqrt();
            s.push = times(s.push, (500.0 / l).min(1.0));
        }
        turns
    }
}

impl Joint {
    fn limit(&self, a: &mut [f32; 2]) {
        let [h0, l0, h1, l1] = self.limits;
        if self.flags & 1 != 0 {
            let r = ((a[0] - l0) * h0).hypot((a[1] - l1) * h1);
            if r > 1.0 {
                *a = [(a[0] - l0) / r + l0, (a[1] - l1) / r + l1];
            }
            return;
        }
        if self.flags & 0x20 != 0 {
            a[0] = a[0].min(h0).max(l0);
        }
        if self.flags & 0x40 != 0 {
            a[1] = a[1].min(h1).max(l1);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn words(w: &[f32]) -> Vec<u8> {
        w.iter().flat_map(|x| x.to_le_bytes()).collect()
    }
    /// A pole 2 m high (bone 0) with a strand held out sideways (bone 1).
    fn bones() -> Vec<Bone> {
        [None, Some(0)]
            .map(|parent| Bone {
                parent,
                t: [0.0, 2000.0, 0.0].map(|x| if parent.is_none() { x } else { 0.0 }),
                r: [0.0; 3],
                size: [1.0; 3],
                turn: None,
            })
            .to_vec()
    }
    fn settings(flags: u32, low: f32, shape: bool) -> Vec<u8> {
        let mut d = 0x0350_4f4du32.to_le_bytes().to_vec();
        if shape {
            d.extend([0u32, 1, 0].iter().flat_map(|x| x.to_le_bytes()));
            d.extend(words(&[0.0, 0.0, 0.0, 1.0, 0.0, -200.0, 0.0, 1.0, 150.0, 150.0, 150.0, 1.0]));
        }
        d.extend((-1i32).to_le_bytes());
        d.extend(0u32.to_le_bytes());
        d.extend(words(&[20.0, 0.9877, 0.014, 200.0, 0.0, 0.0, 0.0, low, 0.0, 0.0, 0.0]));
        d.extend((7 << 16 | flags).to_le_bytes());
        d.extend((shape as u32).to_le_bytes());
        d.extend(vec![0; 4 * shape as usize]);
        d.extend((-2i32).to_le_bytes());
        d
    }
    /// The strand's direction after ten seconds.
    fn hangs(d: &[u8]) -> V3 {
        let c = Cloth::parse(d, &[(7, 1)], &bones()).unwrap();
        let places = [[0.0, 2000.0, 0.0]; 600];
        assert_eq!(c.swing(&bones(), &places, &vec![Vec::new(); 600], true)[0].1.len(), 600);
        let t = c.swing(&bones(), &places, &vec![Vec::new(); 600], false);
        transpose(t[0].1[599])[0]
    }

    #[test]
    fn falls_and_stops() {
        assert!(hangs(&settings(0, 0.0, false))[1] < -0.8);
        let held = hangs(&settings(0x40, -0.5, false));
        assert!((held[1] + 0.5f32.sin()).abs() < 1e-3, "{held:?}");
        // a ball under it: the tip lies on it
        let tip = times(hangs(&settings(0, 0.0, true)), 200.0);
        assert!(dot(sub(tip, [0.0, -200.0, 0.0]), sub(tip, [0.0, -200.0, 0.0])).sqrt() > 140.0, "{tip:?}");
    }
}
