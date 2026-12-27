//! The movies and music of the arcade games on the disc: Tekken 1-3 and StarBlade, in TK5DATA3.BIN.
//!
//! Its eighth part is a folder: u32 count, then u32 length of the rest of the record, name, u32 offset, u32 size. The
//! movies in it are plain MPEG program streams and IPU, without sound. "TK5STRM0" files are music: +8 the byte it loops
//! to, +0xc bytes from there to the end, from +0x10 the left channel's PS-ADPCM and then the right's, 48000 Hz; the
//! flag bytes hold noise. The tenth part is StarBlade's music: u32 count, (offset, size) pairs of 16-bit samples,
//! 48000 Hz, the channels taking turns every 0x200 bytes.
use crate::archive::{Disc, sections, u32_at};
use crate::media;
use crate::sound::mono;
use anyhow::{Context, Result, bail};
use ok_converter_common::io::Vfs;
use serde_json::{Value, json};

const RATE: u32 = 48000;
/// The first Tekken's select screen, told by watching.
const FACES: [&str; 17] = [
    "Kazuya",
    "Paul",
    "Law",
    "Jack",
    "Nina",
    "King",
    "Yoshimitsu",
    "Michelle",
    "Wang",
    "Heihachi",
    "Lee",
    "Prototype Jack",
    "Armor King",
    "Anna",
    "Ganryu",
    "Kuma",
    "Question mark",
];

pub enum Source {
    Movie(Vec<u8>, &'static str),
    Stream(Vec<u8>),
    Samples(Vec<u8>),
}
pub struct Item {
    game: &'static str,
    name: String,
    source: Source,
}

/// (name, offset, size) of the folder's files.
fn folder(d: &[u8]) -> Result<Vec<(String, usize, usize)>> {
    let mut p = 4;
    (0..u32_at(d, 0)?)
        .map(|_| {
            let end = p + 4 + u32_at(d, p)? as usize;
            let name = d.get(p + 4..end.saturating_sub(8)).context("record is cut off")?;
            let r = (
                String::from_utf8_lossy(name).trim_end_matches('\0').to_string(),
                u32_at(d, end - 8)? as usize,
                u32_at(d, end - 4)? as usize,
            );
            p = end;
            Ok(r)
        })
        .collect()
}

pub fn items(disc: &Disc) -> Result<Vec<Item>> {
    let mut out = Vec::new();
    let d = disc.part(7)?;
    // the files of each game stand together, from its opening on
    let mut game = "Tekken";
    for (name, at, size) in folder(&d)? {
        let file = d.get(at..at + size).with_context(|| format!("{name} is outside the archive"))?;
        match name.as_str() {
            "t2movie.pss" => game = "Tekken 2",
            "romdata.arc" => game = "Tekken 3",
            _ => {}
        }
        let mut add = |name: String, source| out.push(Item { game, name, source });
        if file.starts_with(b"TK5STRM0") {
            add(format!("Music {}", name.trim_end_matches(".ovb")), Source::Stream(file.to_vec()));
        } else if name.ends_with(".pss") {
            add("Title movie".into(), Source::Movie(file.to_vec(), "mpeg"));
        } else if name.ends_with(".ipu") {
            add(
                if name.starts_with("NAMCO") { "Namco logo" } else { "Opening" }.into(),
                Source::Movie(file.to_vec(), "ipu"),
            );
        } else if name == "charipu.arc" {
            for (i, clip) in sections(file)?.into_iter().enumerate() {
                add(format!("Select screen: {}", FACES.get(i).unwrap_or(&"?")), Source::Movie(clip.to_vec(), "ipu"));
            }
        }
    }
    let d = disc.part(9)?;
    // its count is of numbers, not of pairs
    for i in 0..u32_at(&d, 0)? as usize / 2 {
        let (at, size) = (u32_at(&d, 4 + 8 * i)? as usize, u32_at(&d, 8 + 8 * i)? as usize);
        let samples = d.get(at..at + size).context("StarBlade's music is cut off")?.to_vec();
        out.push(Item { game: "StarBlade", name: format!("Music {}", i + 1), source: Source::Samples(samples) });
    }
    Ok(out)
}

/// Writes OUT/arcade/NN.mp4 or .ogg.
pub fn export(item: &Item, n: usize, out: &dyn Vfs) -> Result<Value> {
    let mut info = json!({"kind": item.game, "name": item.name});
    let file = format!("arcade/{n:02}.{}", if matches!(item.source, Source::Movie(..)) { "mp4" } else { "ogg" });
    info["file"] = json!(file);
    let tags = [("ALBUM", item.game.to_string()), ("TITLE", item.name.clone())];
    match &item.source {
        Source::Movie(d, format) => media::mp4(d, format, &[], out, &file)?,
        Source::Stream(d) => {
            let (start, rest) = (u32_at(d, 8)? as usize, u32_at(d, 12)? as usize);
            let size = start + rest;
            if 16 + 2 * size > d.len() {
                bail!("channels of {size} bytes in a file of {}", d.len());
            }
            let c = [16, 16 + size].map(|o| mono(&d[o..o + size]).remove(0));
            // some do not loop: nothing comes after the loop point
            if rest > 0 {
                info["loop"] = json!((start / 16 * 28) as f32 / RATE as f32);
            }
            info["seconds"] = json!(media::ogg(out, &file, &c, RATE, &tags)?);
        }
        Source::Samples(d) => {
            let mut c = [Vec::new(), Vec::new()];
            for (i, b) in d.as_chunks::<0x200>().0.iter().enumerate() {
                c[i % 2].extend(b.as_chunks::<2>().0.iter().map(|s| i16::from_le_bytes(*s) as f32 / 32768.0));
            }
            let len = c[0].len().min(c[1].len());
            c.iter_mut().for_each(|c| c.truncate(len));
            info["seconds"] = json!(media::ogg(out, &file, &c, RATE, &tags)?);
        }
    }
    Ok(info)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    #[test]
    fn folder_records() {
        let mut d = vec![2, 0, 0, 0];
        for (name, at, size) in [(&b"mask.bin\0\0\0\0\0\0\0\0"[..], 0x800u32, 5u32), (b"063.ovb\0\0\0\0\0", 0x1000, 7)]
        {
            d.extend((name.len() as u32 + 8).to_le_bytes());
            d.extend(name);
            d.extend(at.to_le_bytes());
            d.extend(size.to_le_bytes());
        }
        assert_eq!(
            super::folder(&d).unwrap(),
            [("mask.bin".to_string(), 0x800, 5), ("063.ovb".to_string(), 0x1000, 7)]
        );
        d.truncate(30);
        assert!(super::folder(&d).is_err());
    }
}
