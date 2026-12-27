//! Body motion banks, version 100: 23 tracks a motion, fewer for animals (positions in millimetres, rotations in 16-bit angles).
//!
//! Bank: u16 100, u16 count, u16 tracks, u16 types[tracks] (0x0b position, 4..=7 rotation), aligned to 4, then u32
//! offsets[count] (bit 0 is a flag).
//! Motion: u16 frames, i8 rotation shift, i8 position shift, u16 position tracks, f32 scale for each of those, then each
//! track's first frame (3 x i16 for a rotation, 3 x f32 for a position), then u32 block offsets from that table's start.
//! A block codes 16 frames: per channel (track x 3) an MSB-first bit stream that starts with its own length (6 bits, in
//! bytes) and holds 4-bit codes, see `CODES`: the first value of a block is the distance from the first frame, the
//! others are second differences. Code 14 repeats the last coded width n (4 bits) times, 15 holds the value to the end.
use crate::archive::u32_at;
use crate::math::{M3, V3, add, apply, cross, dot, mul3, sub, transpose, unit};
use anyhow::{Context, Result, bail};

pub const TRACKS: usize = 23;

/// (bits, bias) for codes 1..=13; 13 is a plain signed 16-bit value.
const CODES: [(u32, i32); 14] = [
    (0, 0),
    (2, 1),
    (2, -4),
    (4, 5),
    (4, -0x14),
    (6, 0x15),
    (6, -0x54),
    (8, 0x55),
    (8, -0x154),
    (10, 0x155),
    (10, -0x554),
    (12, 0x555),
    (12, -0x1554),
    (16, 0),
];

/// One frame: (ax, ay, angle) for a rotation track, x, y, z for a position track.
pub type Frame = [[f32; 3]; TRACKS];

pub struct Bank<'a> {
    d: &'a [u8],
    tracks: usize,
    position: [bool; TRACKS],
    /// Where each slot's motion starts; several slots may share one.
    pub offsets: Vec<usize>,
}

fn u16_at(d: &[u8], o: usize) -> Result<u16> {
    let b = d.get(o..o + 2).with_context(|| format!("no u16 at {o:#x}"))?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

impl<'a> Bank<'a> {
    pub fn parse(d: &'a [u8]) -> Result<Self> {
        let (version, count, tracks) = (u16_at(d, 0)?, u16_at(d, 2)? as usize, u16_at(d, 4)? as usize);
        if version != 100 || tracks > TRACKS {
            bail!("not a body motion bank (version {version}, {tracks} tracks)");
        }
        let mut position = [false; TRACKS];
        for (t, p) in position.iter_mut().enumerate().take(tracks) {
            *p = !(4..=7).contains(&u16_at(d, 6 + 2 * t)?);
        }
        let table = (6 + 2 * tracks).next_multiple_of(4);
        let offsets = (0..count).map(|i| Ok(u32_at(d, table + 4 * i)? as usize & !1)).collect::<Result<_>>()?;
        Ok(Bank { d, tracks, position, offsets })
    }

    pub fn decode(&self, offset: usize) -> Result<Vec<Frame>> {
        let d = self.d.get(offset..).context("motion is outside its bank")?;
        let frames = u16_at(d, 0)? as usize;
        if frames == 0 || frames > 20000 {
            bail!("motion of {frames} frames");
        }
        let (rot_shift, pos_shift) = (d[2] as u32 & 31, d[3] as u32 & 31);
        let f32_at = |o: usize| u32_at(d, o).map(f32::from_bits);
        let scales = (0..u16_at(d, 4)? as usize).map(|i| f32_at(6 + 4 * i)).collect::<Result<Vec<_>>>()?;
        let mut p = 6 + 4 * scales.len();
        let mut base: Frame = [[0.0; 3]; TRACKS];
        for (t, b) in base.iter_mut().enumerate().take(self.tracks) {
            for v in b {
                (*v, p) = if self.position[t] { (f32_at(p)?, p + 4) } else { (u16_at(d, p)? as i16 as f32, p + 2) };
            }
        }
        let table = p;
        let mut out = Vec::with_capacity(frames);
        out.push(base);
        for start in (1..frames).step_by(16) {
            let len = (frames - start).min(16);
            let mut p = table + u32_at(d, table + (start - 1) / 4)? as usize;
            out.resize(start + len, base);
            let (mut nth, mut last) = (0, 0);
            for t in 0..self.tracks {
                let scale = if self.position[t] {
                    nth += 1;
                    *scales.get(nth - 1).context("position track without a scale")?
                } else {
                    0.0
                };
                for c in 0..3 {
                    let head = *d.get(p).context("motion block is cut off")?;
                    let bits = d.get(p..p + (head >> 2) as usize).context("motion channel is cut off")?;
                    p += (head >> 2) as usize;
                    for (k, v) in channel(bits, len, &mut last).into_iter().enumerate() {
                        out[start + k][t][c] = if self.position[t] {
                            base[t][c] + (v << pos_shift) as f32 * scale
                        } else {
                            // the sum runs in the shifted-down angle and wraps at 16 bits
                            ((((base[t][c] as i32) >> rot_shift) + v) << rot_shift) as i16 as f32
                        };
                    }
                }
            }
        }
        Ok(out)
    }
}

/// The `n` values of one channel of a block, as distances from the motion's first frame.
/// `last` is the code before a repeat; the game carries it over from the channel before.
fn channel(d: &[u8], n: usize, last: &mut usize) -> Vec<i32> {
    let mut at = 6;
    let mut get = |bits: u32| {
        (0..bits).fold(0i32, |v, _| {
            let b = d.get(at / 8).map_or(0, |b| b >> (7 - at % 8) & 1);
            at += 1;
            v << 1 | b as i32
        })
    };
    let (mut acc, mut vel, mut left) = (0i32, 0i32, 0i32);
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        let code = if left > 0 {
            left -= 1;
            *last
        } else {
            match get(4) as usize {
                14 => {
                    left = get(4);
                    continue;
                }
                15 => {
                    *last = 0;
                    out.resize(n, acc);
                    break;
                }
                c => {
                    *last = c;
                    c
                }
            }
        };
        let v = match code {
            13 => get(16) as i16 as i32,
            c => get(CODES[c].0) + CODES[c].1,
        };
        if out.is_empty() {
            acc = v;
        } else {
            vel += v;
            acc += vel;
        }
        out.push(acc);
    }
    out
}

/// (track, file bone): the game's table at 0x47e0b8, from its own bone order to the model file's.
const TRACK_BONE: [(usize, usize); 18] = [
    (4, 2),
    (5, 4),
    (7, 5),
    (8, 6),
    (9, 7),
    (10, 8),
    (11, 9),
    (12, 10),
    (13, 11),
    (14, 12),
    (15, 13),
    (16, 14),
    (17, 15),
    (18, 16),
    (19, 17),
    (20, 18),
    (21, 19),
    (22, 20),
];

/// A rotation track's matrix: the axis is Z turned by X(ax), then Y(ay); the angle runs the other way.
fn turn(v: V3) -> M3 {
    let k = std::f32::consts::TAU / 65536.0;
    let (ax, ay) = (v[0] * k, v[1] * k);
    let d = [ax.cos() * ay.sin(), -ax.sin(), ax.cos() * ay.cos()];
    let (s, c) = (-v[2] * k).sin_cos();
    let e = 1.0 - c;
    [
        [c + d[0] * d[0] * e, d[0] * d[1] * e - d[2] * s, d[0] * d[2] * e + d[1] * s],
        [d[1] * d[0] * e + d[2] * s, c + d[1] * d[1] * e, d[1] * d[2] * e - d[0] * s],
        [d[2] * d[0] * e - d[1] * s, d[2] * d[1] * e + d[0] * s, c + d[2] * d[2] * e],
    ]
}

/// x along `a`, y = `b` made square to it, z = x * y; then the same frame leaned so that x runs along `c`.
fn frame(a: V3, b: V3, c: V3) -> M3 {
    let x = unit(a);
    let y = unit(sub(b, x.map(|v| v * dot(b, x))));
    let z = cross(x, y);
    let x2 = unit(c);
    let z2 = unit(sub(z, x2.map(|v| v * dot(z, x2))));
    transpose([x2, cross(z2, x2), z2])
}

/// The game sets only the pelvis (track 5) and the chest (track 4), and bends the two spine bones between them (0x2bc8c8;
/// its points are at 0x47dff0). Returns the turns of the lower and the upper spine.
fn spine(x6: f32, chest: M3, pelvis: M3) -> (M3, M3) {
    let o = [0.0; 3];
    let p0 = apply(pelvis, o, [-130.0, 400.0, 0.0]);
    let p1 = apply(pelvis, o, [x6, 0.0, 0.0]);
    let b = apply(chest, o, [130.0, -400.0, 0.0]);
    let c = apply(chest, o, [400.0, 0.0, 0.0]);
    let lower = frame(add(b, p0), c, add(p1, c));
    let d = apply(lower, o, [130.0, 0.0, 0.0]);
    let upper = frame(sub(b, d), sub(c, d), sub(c, d));
    (lower, mul3(transpose(lower), upper))
}

/// A frame as (file bone, turn) of the tracked bones, and the place of the root bone.
pub fn pose(f: &Frame, scale: f32) -> (V3, Vec<(usize, M3)>) {
    let (lower, upper) = spine(f[6][0], turn(f[4]), turn(f[5]));
    let mut r = vec![(0, turn(f[3])), (3, upper)];
    r.extend(TRACK_BONE.map(|(t, b)| (b, if t == 4 { lower } else { turn(f[t]) })));
    (place(f, scale), r)
}

/// The same for somebody in a crowd, whose bones follow the tracks plainly (0x2c5e70). `kind` 0 is a human (its table is at
/// 0x47e278; the neck's track 7 and the head's track 8 share a bone), the others are animals.
pub fn crowd_pose(f: &Frame, kind: u32, bones: usize, scale: f32) -> (V3, Vec<(usize, M3)>) {
    let turns = (0..bones.min(TRACKS - 3)).map(|b| {
        (
            b,
            match (kind, b) {
                (0, 3) => mul3(turn(f[7]), turn(f[8])),
                (0, 4..) => turn(f[(b + 5).min(TRACKS - 1)]),
                _ => turn(f[b + 3]),
            },
        )
    });
    (place(f, scale), turns.collect())
}

fn place(f: &Frame, scale: f32) -> V3 {
    [f[0][0] + f[1][0], f[0][1] + f[1][1], -(f[0][2] + f[1][2])].map(|v| v * scale)
}

/// One frame of a motion in an older bank (version 1: the hands' and the face's), as the game reads it (0x25c840).
/// Bank: u16 1, count, tracks, tracks, u32 offsets[count], u16 types[tracks]. Motion: u16 frames, the first and the last
/// frame (3 x i16 a track), then the blocks' places in u16s from the motion's start. A block's channel is a bit stream,
/// lowest bit first, that starts with its own length in u16s (9 bits).
fn old_frame(d: &[u8], motion: usize, frame: usize) -> Result<Vec<[i16; 3]>> {
    let (count, tracks) = (u16_at(d, 2)? as usize, u16_at(d, 4)? as usize);
    if u16_at(d, 0)? != 1 || motion >= count {
        bail!("not a hand or face motion bank with a motion {motion}");
    }
    let m = u32_at(d, 8 + 4 * motion)? as usize & !1;
    if frame + 1 >= u16_at(d, m)? as usize {
        bail!("motion {motion} has no frame {frame} before its last");
    }
    let mut out = vec![[0i16; 3]; tracks];
    let mut p = m + 2 * u16_at(d, m + 2 + 12 * tracks + 2 * (frame.saturating_sub(1) / 16))? as usize;
    for (t, v) in out.iter_mut().enumerate() {
        let shift = if (5..=8).contains(&u16_at(d, 8 + 4 * count + 2 * t)?) { 4 } else { 2 };
        for (c, v) in v.iter_mut().enumerate() {
            *v = u16_at(d, m + 2 + 6 * t + 2 * c)? as i16;
            if frame == 0 {
                continue;
            }
            let size = 2 * (u16_at(d, p)? as usize & 0x1ff);
            *v = old_channel(d.get(p..p + size).context("hand channel is cut off")?, *v, (frame - 1) % 16 + 1, shift);
            p += size;
        }
    }
    Ok(out)
}

/// The value after `steps` steps. A code is 3 bits (what to add) and a flag: with it, 4 more bits say how often it repeats.
fn old_channel(d: &[u8], first: i16, steps: usize, shift: u32) -> i16 {
    let mut at = 9;
    let mut get = |bits: usize| {
        let v = (0..bits).fold(0, |v, i| v | (d.get((at + i) / 8).map_or(0, |b| b >> ((at + i) % 8) & 1) as i32) << i);
        at += bits;
        v
    };
    let (mut v, mut code, mut left) = (first, 0, 0);
    for _ in 0..steps {
        if left > 0 {
            left -= 1;
        } else {
            code = get(4);
            if code > 7 {
                (code, left) = (code - 8, get(4) + 1);
            }
        }
        let add = match code {
            1 => get(6) - 0x54,
            2 => get(4) - 0x14,
            3 => get(2) - 4,
            4 => get(2) + 1,
            5 => get(4) + 5,
            6 => get(6) + 0x15,
            7 => {
                v = ((get(12) << 20 >> 20) << shift) as i16;
                0
            }
            _ => 0,
        };
        v = v.wrapping_add((add << shift) as i16);
    }
    v
}

/// The hands as the game resets them (0x1f6b70), half closed: finger pose 2 for the hand of bone 10 (file bones 55..=69),
/// pose 1, mirrored, for the hand of bone 14 (70..=84). The poses are the first frames of the hand bank's first motion.
/// shortcut: moves can choose other hand poses in the move data; read those once moves are wanted.
pub fn hands(bank: &[u8]) -> Result<Vec<(usize, M3)>> {
    let mut out = Vec::new();
    for (first, frame, right) in [(55, 2, false), (70, 1, true)] {
        for (k, v) in old_frame(bank, 0, frame)?.into_iter().take(15).enumerate() {
            let mut r = turn(v.map(f32::from));
            if right {
                // 0x25e948: the fingers' first joints mirror y, the others y and z
                let d = if k % 3 == 0 { [1.0, -1.0, 1.0] } else { [1.0, -1.0, -1.0] };
                r = std::array::from_fn(|i| std::array::from_fn(|j| r[i][j] * d[i] * d[j]));
            }
            out.push((first + k, r));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn old_channel_codes() {
        // length 9 bits, then lowest bit first: 4 (+1) with 2; 5 (+5) repeated 0 + 2 times with 1 and 0; 7: the value -1
        let bits = "000000000 0010 01 1011 0000 1000 0000 1110 111111111111";
        let mut d = vec![0u8; 8];
        for (i, b) in bits.chars().filter(|c| *c != ' ').enumerate() {
            d[i / 8] |= ((b == '1') as u8) << (i % 8);
        }
        assert_eq!([1, 2, 3, 4].map(|n| super::old_channel(&d, 10, n, 2)), [22, 46, 66, -4]);
    }

    #[test]
    fn channel_codes() {
        // length 0, then: 3 + 5, 1 + 1 (velocity 2), repeat n = 2 of code 1 with 0 and 1, stop
        let bits = "000000 0011 0011 0001 01 1110 0010 00 01 1111";
        let mut d = vec![0u8; 8];
        for (i, b) in bits.chars().filter(|c| *c != ' ').enumerate() {
            d[i / 8] |= ((b == '1') as u8) << (7 - i % 8);
        }
        assert_eq!(super::channel(&d, 6, &mut 0), [8, 10, 13, 18, 18, 18]);
    }
}
