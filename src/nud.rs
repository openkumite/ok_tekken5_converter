//! `NUDP` meshes (Namco's NUD, PS2 flavour).
//!
//! Header (0x20): "NUDP", u32 size, u16 version, u16 object count, u32 0, f32 bounding sphere[4]. Then per object 0x18
//! bytes (u8[4] bones, u16 polygon count, u16, f32 sphere[4]), followed by its polygons of 0x28 bytes:
//!   u32 texture id | u32 GS state offset | u32 light offset | u32 shader | u32 VIF offset
//!   u16 VIF size in quadwords, u16 kind | u32 extra offset | u8 extra kind, u8 0, u8[10] bone palette (0xff = none)
//! An extra of kind 1 moves the texture: 8 x f32, from +0x18 the way it goes in a second, in texture widths and heights.
//! GS state: u64 registers, +8 TEST, +0x10 ALPHA, +0x18 CLAMP, +0x20 TEX1.
//! The VIF stream holds batches, each one triangle strip, ended by MSCAL. Unpack addresses: 1 position, 2 normal,
//! 3 colour, 4 UV, 5 a second UV, which some shaders use instead (every 5 quadwords), 0xcc weights, 0xcd bone slots x 7 (every 2 quadwords).
//! Unpacks without data (STCYCL with CL = 0) flag vertices that finish no triangle.
use crate::archive::u32_at;
use anyhow::{Context, Result, bail};

#[derive(Clone, Copy, Default)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub nrm: [f32; 3],
    pub uv: [f32; 2],
    pub uv2: [f32; 2],
    pub color: [u8; 4],
    pub weights: [f32; 4],
    /// The triangle this vertex would finish is not drawn: a new strip starts.
    pub no_draw: bool,
    /// Skeleton bones (the palette already applied).
    pub bones: [u8; 4],
}

#[derive(Clone, Default)]
pub struct Polygon {
    pub object: usize,
    pub texture: u32,
    /// Which VU1 program draws it; 0x1003____ and 0x1001____ take the UV from the normal (a mirror-ball picture).
    pub shader: u32,
    pub alpha: u64,
    pub clamp: u64,
    /// How far the UVs move in a second.
    pub scroll: [f32; 2],
    /// In arenas: frames, first frame, shortest and longest time a frame, of a texture that is a film.
    pub flip: [u8; 4],
    pub skinned: bool,
    pub colored: bool,
    pub strips: Vec<Vec<Vertex>>,
}

fn f32_at(d: &[u8], o: usize) -> Result<f32> {
    Ok(f32::from_bits(u32_at(d, o)?))
}
fn u64_at(d: &[u8], o: usize) -> Result<u64> {
    Ok(u32_at(d, o)? as u64 | (u32_at(d, o + 4)? as u64) << 32)
}

pub fn parse(d: &[u8]) -> Result<Vec<Polygon>> {
    if !d.starts_with(b"NUDP") {
        bail!("not a NUDP mesh");
    }
    let half = |o: usize| u32_at(d, o & !3).map(|v| (v >> ((o & 2) * 8)) as u16);
    let mut out = Vec::new();
    let mut p = 0x20;
    for object in 0..half(10)? as usize {
        let polys = half(p + 4)?;
        p += 0x18;
        for _ in 0..polys {
            let gs = u32_at(d, p + 4)? as usize;
            let palette: [u8; 10] = d.get(p + 30..p + 40).context("bone palette is cut off")?.try_into()?;
            let start = u32_at(d, p + 16)? as usize;
            let end = start + half(p + 20)? as usize * 16;
            let mut poly = Polygon {
                object,
                texture: u32_at(d, p)?,
                shader: u32_at(d, p + 12)?,
                alpha: u64_at(d, gs + 0x10)?,
                clamp: u64_at(d, gs + 0x18)?,
                scroll: match u32_at(d, p + 28)? & 0xff {
                    1 => {
                        let at = u32_at(d, p + 24)? as usize;
                        [f32_at(d, at + 24)?, f32_at(d, at + 28)?].map(|x| if x.abs() < 1e-4 { 0.0 } else { x })
                    } // 1e-8 is a sine of 180 degrees
                    _ => [0.0; 2],
                },
                ..Default::default()
            };
            strips(d.get(start + 4..end).context("vertex data is outside the mesh")?, &palette, &mut poly)
                .with_context(|| format!("object {object}"))?;
            // the skin shaders (0x1002____) keep settings of the highlight there: mostly 0, and 32 for alpha
            if poly.shader >> 16 == 0x1002 {
                poly.colored = false;
                poly.strips.iter_mut().flatten().for_each(|v| v.color = [0x80; 4]);
            }
            if poly.shader >> 16 == 0x8000 && poly.shader & 0x30 == 0x30 {
                poly.strips.iter_mut().flatten().for_each(|v| v.uv = v.uv2);
            }
            out.push(poly);
            p += 0x28;
        }
    }
    Ok(out)
}

fn strips(d: &[u8], palette: &[u8; 10], poly: &mut Polygon) -> Result<()> {
    let (mut o, mut fill) = (0, false);
    let mut cur: Vec<Vertex> = Vec::new();
    while o + 4 <= d.len() {
        let code = u32_at(d, o)?;
        o += 4;
        let num = match code >> 16 & 0xff {
            0 => 256,
            n => n as usize,
        };
        match code >> 24 & 0x7f {
            // STCYCL with CL = 0: the next unpacks only fill, with no data
            0x01 => fill = code & 0xff == 0,
            0x20 => o += 4,         // STMASK
            0x30 | 0x31 => o += 16, // STROW, STCOL
            // MSCAL, MSCNT, MSCALF: the batch is complete
            0x14 | 0x15 | 0x17 => {
                if !cur.is_empty() {
                    poly.strips.push(std::mem::take(&mut cur));
                }
            }
            c if c >= 0x60 => {
                let slot = code as usize & 0x3ff;
                if fill {
                    // sets the no-draw flag (the position's w) of the vertices these quadwords belong to
                    let first = slot.checked_sub(1).context("no-draw flags on the vertex count")? / 5;
                    for v in cur.iter_mut().skip(first).take(num.div_ceil(5)) {
                        v.no_draw = true;
                    }
                    continue;
                }
                let (n, bytes) = ((c >> 2 & 3) as usize + 1, 4usize >> (c & 3));
                let len = (n * bytes * num).next_multiple_of(4);
                let data = d.get(o..o + len).context("VIF unpack is cut off")?;
                o += len;
                if slot == 0 {
                    continue; // the vertex count
                }
                if slot == 1 {
                    cur = vec![Vertex { color: [0x80; 4], weights: [1.0, 0.0, 0.0, 0.0], ..Default::default() }; num];
                }
                if cur.len() != num {
                    bail!("unpack of {num} values to {slot:#x} in a batch of {} vertices", cur.len());
                }
                for (v, e) in cur.iter_mut().zip(data.chunks_exact(n * bytes)) {
                    match (slot, n, bytes) {
                        (1, 3, 4) => v.pos = [f32_at(e, 0)?, f32_at(e, 4)?, f32_at(e, 8)?],
                        (2, 3, 4) => v.nrm = [f32_at(e, 0)?, f32_at(e, 4)?, f32_at(e, 8)?],
                        (3, 4, 1) => v.color = [e[0], e[1], e[2], e[3]],
                        (4, 2, 4) => v.uv = [f32_at(e, 0)?, f32_at(e, 4)?],
                        (5, 2, 4) => v.uv2 = [f32_at(e, 0)?, f32_at(e, 4)?],
                        (0xcc, 4, 4) => v.weights = [f32_at(e, 0)?, f32_at(e, 4)?, f32_at(e, 8)?, f32_at(e, 12)?],
                        (0xcd, 4, 1) => {
                            for (b, &s) in v.bones.iter_mut().zip(e) {
                                *b = *palette.get(s as usize / 7).context("bone slot is outside the palette")?;
                            }
                        }
                        _ => bail!("unknown vertex data: {n} x {bytes} bytes at {slot:#x}"),
                    }
                }
                poly.skinned |= slot == 0xcc;
                poly.colored |= slot == 3;
            }
            _ => {}
        }
    }
    if !cur.is_empty() {
        poly.strips.push(cur);
    }
    Ok(())
}
