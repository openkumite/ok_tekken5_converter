//! `MIF`: the material file beside each mesh. It keeps the artists' object names, and tells which objects belong to
//! which customization item.
//!
//! "MIF\0", .., u32 object count (+0x10), u32 offsets of the 0xc0-byte object records, the names, and the options.
//! An object record: u32 offset of its name, i32 parent object or -1, 8 bytes 0, and f32 matrix[16], where the object stands
//! in the scene (not in the parent); +0x50 how it moves (u32 flags), +0xa0 its film (see `ways`). Options: u32 block count, 12 bytes 0, then blocks of
//! (10-byte name, u16 version, u32 size): "ysSetInfo" lists, from u32 count / u32 start at +16,
//! records of (u32 name, u32 0, u32 n, n x u32 object name), the strings' offsets counting from the block's start.
//! "OPTINFO" lists the swinging joints: u32 count at +16, then from +32 (u32 id, u32 bone, 8 bytes 0).
//! A record's name is DRAW_ITEM_<codes> (drawn when the item is worn) or DRAW_CHAR_<codes> (hidden when it is worn).
use crate::archive::u32_at;
use anyhow::{Context, Result, bail};

pub struct Group {
    pub name: String,
    pub objects: Vec<usize>,
}

fn text(d: &[u8], o: usize) -> Result<String> {
    let s = d.get(o..).context("name is outside the material file")?;
    Ok(String::from_utf8_lossy(&s[..s.iter().position(|&b| b == 0).unwrap_or(s.len())]).into_owned())
}

/// Each object's parent and its matrix.
pub fn places(d: &[u8]) -> Result<Vec<(Option<usize>, [f32; 16])>> {
    let (count, records) = (u32_at(d, 16)? as usize, u32_at(d, 20)? as usize);
    (0..count)
        .map(|i| {
            let at = records + 0xc0 * i;
            let mut m = [0.0; 16];
            for (k, x) in m.iter_mut().enumerate() {
                *x = f32::from_bits(u32_at(d, at + 16 + 4 * k)?);
            }
            Ok((Some(u32_at(d, at + 4)? as usize).filter(|&p| p < count), m))
        })
        .collect()
}

/// It turns about the vertical, to face the camera.
pub const AIM: u32 = 0x400;
/// The wind bends it.
pub const SWAY: u32 = 0x1000;

/// How each object moves: its flags, and the film of its textures 0x1____ (u8 frames, first frame, shortest and longest
/// time of a frame in 60ths of a second; the frames' ids follow each other).
pub fn ways(d: &[u8]) -> Result<Vec<(u32, [u8; 4])>> {
    let (count, records) = (u32_at(d, 16)? as usize, u32_at(d, 20)? as usize);
    (0..count)
        .map(|i| Ok((u32_at(d, records + 0xc0 * i + 0x50)?, u32_at(d, records + 0xc0 * i + 0xa0)?.to_le_bytes())))
        .collect()
}

/// Where the option blocks start.
fn blocks(d: &[u8]) -> Result<Vec<usize>> {
    let mut p = u32_at(d, 28)? as usize;
    if p + 16 > d.len() {
        return Ok(Vec::new()); // some arenas' files have no options
    }
    let count = u32_at(d, p)?;
    p += 16;
    (0..count)
        .map(|_| {
            let at = p;
            p += u32_at(d, p + 12)? as usize;
            Ok(at)
        })
        .collect()
}

/// The swinging joints: (id, bone).
pub fn joints(d: &[u8]) -> Result<Vec<(u32, usize)>> {
    let mut out = Vec::new();
    for p in blocks(d)?.into_iter().filter(|&p| d[p..].starts_with(b"OPTINFO")) {
        for i in 0..u32_at(d, p + 16)? as usize {
            out.push((u32_at(d, p + 32 + 16 * i)?, u32_at(d, p + 36 + 16 * i)? as usize));
        }
    }
    Ok(out)
}

/// The object names and the draw groups.
pub fn parse(d: &[u8]) -> Result<(Vec<String>, Vec<Group>)> {
    if !d.starts_with(b"MIF\0") {
        bail!("not a material file");
    }
    let at = |o: usize| u32_at(d, o).map(|v| v as usize);
    let (count, records, strings) = (at(16)?, at(20)?, at(24)?);
    let names = (0..count).map(|i| text(d, strings + at(records + 0xc0 * i)?)).collect::<Result<Vec<_>>>()?;
    let mut groups = Vec::new();
    // "ysSetInfo" as it is spelt
    for p in blocks(d)?.into_iter().filter(|&p| d[p..].starts_with(b"ysSetInfo")) {
        let mut r = p + at(p + 20)?;
        for _ in 0..at(p + 16)? {
            let n = at(r + 8)?;
            let mut wanted = Vec::new();
            for i in 0..n {
                let o = at(r + 12 + 4 * i)?;
                // from 0x10000 on it is the id of a texture that the item swaps, not a name
                if o < 0x10000 {
                    wanted.push(text(d, p + o)?);
                }
            }
            let objects = (0..count).filter(|&i| wanted.contains(&names[i])).collect();
            groups.push(Group { name: text(d, p + at(r)?)?, objects });
            r += 12 + 4 * n;
        }
    }
    Ok((names, groups))
}
