//! TIM2 pictures (Sony's PS2 texture file) to RGBA. Tekken 5 gives each one an id in a `GIDX` block of its header;
//! meshes name their textures by that id.
use crate::archive::{Disc, u32_at};
use anyhow::{Result, bail};
use ok_converter_common::io::Vfs;
use serde_json::{Value, json};

#[derive(Clone)]
pub struct Picture {
    /// The `GIDX` id, where the picture has one.
    pub id: Option<u32>,
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

fn color(d: &[u8], i: usize, bytes: usize) -> [u8; 4] {
    let Some(c) = d.get(i * bytes..(i + 1) * bytes) else { return [0; 4] };
    match bytes {
        2 => {
            let v = u16::from_le_bytes([c[0], c[1]]);
            let e = |x: u16| ((x & 31) as u32 * 255 / 31) as u8;
            [e(v), e(v >> 5), e(v >> 10), if v & 0x8000 != 0 { 255 } else { 0 }]
        }
        3 => [c[0], c[1], c[2], 255],
        // PS2 alpha: 0x80 is opaque
        _ => [c[0], c[1], c[2], (c[3] as u32 * 255 / 128).min(255) as u8],
    }
}

/// One picture at `p`, and its size in the file.
fn picture(d: &[u8], p: usize) -> Result<(Picture, usize)> {
    if p + 48 > d.len() {
        bail!("TIM2 picture header is cut off");
    }
    let u16_at = |o: usize| u16::from_le_bytes([d[p + o], d[p + o + 1]]) as usize;
    let (total, clut_len, img_len) = (u32_at(d, p)? as usize, u32_at(d, p + 4)? as usize, u32_at(d, p + 8)? as usize);
    let (head, colors, clut_type, kind) = (u16_at(12), u16_at(14), d[p + 18], d[p + 19]);
    let (w, h) = (u16_at(20), u16_at(22));
    if head < 48 || total < head + clut_len + img_len || p + total > d.len() || w == 0 || h == 0 || w > 4096 || h > 4096
    {
        bail!("bad TIM2 picture header at {p:#x}");
    }
    // tiny pictures are padded at the end
    let (img, clut) = d[p + head..p + total].split_at(img_len);
    let bits = match kind {
        1 => 16,
        2 => 24,
        3 => 32,
        4 => 4,
        5 => 8,
        k => bail!("TIM2 image type {k}"),
    };
    if img.len() * 8 < w * h * bits {
        bail!("TIM2 image data is cut off");
    }
    let clut_bytes = match clut_type & 0x3f {
        1 => 2,
        2 => 3,
        _ => 4,
    };
    // 256-colour palettes are stored in the GS's CSM1 order: entries 8..16 and 16..24 of every 32 are swapped
    let pal: Vec<[u8; 4]> = (0..colors)
        .map(|i| match i & 0x18 {
            0x08 if colors == 256 && clut_type & 0x80 == 0 => i + 8,
            0x10 if colors == 256 && clut_type & 0x80 == 0 => i - 8,
            _ => i,
        })
        .map(|i| color(clut, i, clut_bytes))
        .collect();
    let rgba = (0..w * h)
        .flat_map(|i| match kind {
            4 => pal.get((img[i / 2] >> ((i & 1) * 4) & 15) as usize).copied().unwrap_or_default(),
            5 => pal.get(img[i] as usize).copied().unwrap_or_default(),
            k => color(img, i, k as usize + 1),
        })
        .collect();
    let ext = &d[p + 48..p + head];
    let id = ext.windows(4).position(|w| w == b"GIDX").and_then(|o| u32_at(ext, o + 8).ok());
    Ok((Picture { id, width: w, height: h, rgba }, total))
}

/// Every TIM2 picture anywhere in `d`, with its offset.
pub fn scan(d: &[u8]) -> Vec<(usize, Picture)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 16 <= d.len() {
        if &d[i..i + 4] == b"TIM2" && d[i + 4] == 4 {
            let mut p = i + 16;
            for _ in 0..u16::from_le_bytes([d[i + 6], d[i + 7]]) {
                match picture(d, p) {
                    Ok((pic, len)) => {
                        out.push((p, pic));
                        p += len;
                    }
                    Err(e) => {
                        eprintln!("warning: {e}; the pictures after it are left out");
                        break;
                    }
                }
            }
        }
        i += 4;
    }
    out
}

/// Writes the pictures of a file outside the models and arenas (menus, faces, effects) to OUT/textures/NNNN_KK.png.
pub fn export(disc: &Disc, id: u32, out: &dyn Vfs) -> Result<Option<Value>> {
    let model = (230..1110).contains(&id) && (id - 230) % 11 == 10;
    let arena = (1113..1185).contains(&id) && (id - 1113).is_multiple_of(4);
    if model || arena || crate::archive::MUSIC.contains(&id) {
        return Ok(None);
    }
    let Some(d) = disc.read(id)? else { return Ok(None) };
    // some menus are packed as a whole
    let d = crate::lz::unpack(&d).ok().filter(|u| u.len() > d.len()).unwrap_or(d);
    let mut files = Vec::new();
    for (k, (_, p)) in scan(&d).iter().enumerate() {
        let file = format!("textures/{id:04}_{k:02}.png");
        out.write(&file, &png(p)?)?;
        files.push(json!({"file": file, "width": p.width, "height": p.height}));
    }
    Ok((!files.is_empty()).then(|| json!({"name": format!("File {id}"), "files": files})))
}

pub fn png(p: &Picture) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    let mut e = png::Encoder::new(&mut v, p.width as u32, p.height as u32);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.write_header()?.write_image_data(&p.rgba)?;
    Ok(v)
}
