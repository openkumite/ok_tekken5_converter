//! Skeletons: u16 50, u16 bone count, f32 scale, u32 offsets of the parents (i32), the positions (3 x f32, millimetres)
//! and the rotations (3 x f32, radians, Z * Y * X), all relative to the parent.
use crate::archive::u32_at;
use crate::math::{M3, M4, euler_zyx, mul, trs};
use anyhow::{Result, bail};

#[derive(Clone)]
pub struct Bone {
    pub parent: Option<usize>,
    pub t: [f32; 3],
    pub r: [f32; 3],
    pub size: [f32; 3],
    /// The turn as a matrix, where it is not `r`'s.
    pub turn: Option<M3>,
}

impl Bone {
    pub fn matrix(&self) -> M3 {
        self.turn.unwrap_or_else(|| euler_zyx(self.r))
    }
}

pub fn parse(d: &[u8]) -> Result<Vec<Bone>> {
    let head = u32_at(d, 0)?;
    if head & 0xffff != 50 {
        bail!("not a skeleton");
    }
    let (par, pos, rot) = (u32_at(d, 8)? as usize, u32_at(d, 12)? as usize, u32_at(d, 16)? as usize);
    let v3 = |o: usize| -> Result<[f32; 3]> {
        Ok([f32::from_bits(u32_at(d, o)?), f32::from_bits(u32_at(d, o + 4)?), f32::from_bits(u32_at(d, o + 8)?)])
    };
    (0..(head >> 16) as usize)
        .map(|i| {
            let p = u32_at(d, par + 4 * i)? as i32;
            if p >= i as i32 {
                bail!("bone {i} comes before its parent {p}");
            }
            Ok(Bone {
                parent: usize::try_from(p).ok(),
                t: v3(pos + 12 * i)?,
                r: v3(rot + 12 * i)?,
                size: [1.0; 3],
                turn: None,
            })
        })
        .collect()
}

/// How much bigger than the shared motions the fighter is.
pub fn scale(d: &[u8]) -> Result<f32> {
    u32_at(d, 4).map(f32::from_bits)
}

/// World matrices of the bind pose.
pub fn world(bones: &[Bone]) -> Vec<M4> {
    let mut w: Vec<M4> = Vec::with_capacity(bones.len());
    for b in bones {
        let m = b.matrix();
        let l = trs(b.t, m.map(|r| [r[0] * b.size[0], r[1] * b.size[1], r[2] * b.size[2]]));
        w.push(b.parent.map_or(l, |p| mul(&w[p], &l)));
    }
    w
}
