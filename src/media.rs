//! Music, sounds and movies.
//!
//! Music: DATA1 files 30.., Namco's "NPSF": +4 version, +8 bytes a channel, +0xc channels, +0x10 interleave, +0x14 the
//! sample it loops to (u32::MAX: does not), +0x18 rate, +0x34 name; PS-ADPCM from 0x800. Not encrypted.
//!
//! Sounds: file 6 holds a "PHDp" header for each bank of PS-ADPCM sounds: +8 u16 count, +0xc bank size, then 0x50-byte
//! records from +0x10: +0x18 pitch (0x1000 is 48000 Hz), +0x38 size, +0x3c offset.
//! Spoken lines: section files whose sections are bare PS-ADPCM, one voice, 22050 Hz (the stream player's flags allow only
//! 48000, 44100 and 22050).
//!
//! Movies: DATA0 files 1..=44, blocks of 0x4800 bytes: u32 0 video / 1 sound, u32 0, u32 size, u32 last block, a check
//! value, the data from +0x40. MPEG-2 video, 29.97 a second, and stereo PS-ADPCM, 0x2200 bytes a side, 44100 Hz.
use crate::archive::{Disc, sections, u32_at};
use crate::character::FIGHTERS;
use anyhow::{Context, Result, bail};
use ok_converter_common::io::Vfs;
use rayon::prelude::*;
use serde_json::{Value, json};
use std::num::{NonZeroU8, NonZeroU32};
use std::process::Command;

pub const MOVIES: std::ops::Range<u32> = 1..45;
/// Which file holds the sounds of header n of file 6; the headers after these repeat the fighters'.
pub const BANKS: u32 = 55;
/// The narrator's prologues (a file for each fighter but Jinpachi) and the lines of the story scenes.
const PROLOGUES: u32 = 115;
pub const SCENES: std::ops::Range<u32> = 1243..1374;
const SPEECH_RATE: u32 = 22050;

/// PS-ADPCM: 16-byte frames of (shift and filter, flags, 28 four-bit samples).
fn decode(d: &[u8], out: &mut Vec<f32>, last: &mut [i32; 2]) {
    const F: [[i32; 2]; 5] = [[0, 0], [60, 0], [115, -52], [98, -55], [122, -60]];
    for f in d.as_chunks::<16>().0 {
        let (shift, k) = ((f[0] & 15).min(12), F[(f[0] >> 4).min(4) as usize]);
        for n in f[2..].iter().flat_map(|b| [b & 15, b >> 4]) {
            let s = ((n as i16) << 12) as i32 >> shift;
            let v = (s + ((last[0] * k[0] + last[1] * k[1]) >> 6)).clamp(-32768, 32767);
            *last = [v, last[0]];
            out.push(v as f32 / 32768.0);
        }
    }
}

/// Channels that take turns every `interleave` bytes.
fn split(d: &[u8], channels: usize, interleave: usize) -> Vec<Vec<f32>> {
    let mut out = vec![Vec::new(); channels];
    let mut last = vec![[0; 2]; channels];
    for (i, b) in d.chunks(interleave).enumerate() {
        decode(b, &mut out[i % channels], &mut last[i % channels]);
    }
    let n = out.iter().map(Vec::len).min().unwrap_or(0);
    out.iter_mut().for_each(|c| c.truncate(n));
    out
}

pub fn mono(d: &[u8]) -> Vec<Vec<f32>> {
    split(d, 1, d.len().max(1))
}

/// Writes Ogg Vorbis. Returns the length in seconds.
pub fn ogg(out: &dyn Vfs, file: &str, c: &[Vec<f32>], rate: u32, tags: &[(&str, String)]) -> Result<f32> {
    if c[0].is_empty() {
        bail!("no sound");
    }
    let mut b = vorbis_rs::VorbisEncoderBuilder::new(
        NonZeroU32::new(rate).context("rate 0")?,
        NonZeroU8::new(c.len() as u8).context("no channels")?,
        Vec::new(),
    )?;
    b.comment_tags(tags.iter().map(|(k, v)| (*k, v.as_str())))?;
    let mut e = b.build()?;
    for at in (0..c[0].len()).step_by(4096) {
        e.encode_audio_block(c.iter().map(|c| &c[at..(at + 4096).min(c.len())]).collect::<Vec<_>>())?;
    }
    out.write(file, &e.finish()?)?;
    Ok(c[0].len() as f32 / rate as f32)
}

pub fn music(disc: &Disc, id: u32, out: &dyn Vfs) -> Result<Value> {
    let d = disc.raw(false, disc.asset(id)?.context("no such file")?)?;
    if !d.starts_with(b"NPSF") {
        bail!("not an NPSF stream");
    }
    let at = |o| u32_at(&d, o);
    let (size, channels, interleave, loops, rate) =
        (at(8)? as usize, at(12)? as usize, at(16)? as usize, at(20)?, at(24)?);
    if !(1..=2).contains(&channels) || interleave == 0 {
        bail!("{channels} channels, interleave {interleave}");
    }
    let raw = &d[0x34..0x44];
    let name = String::from_utf8_lossy(&raw[..raw.iter().position(|&b| b == 0).unwrap_or(16)]).into_owned();
    // the names are cut at 16 letters, sometimes inside ".wav"
    let name = name
        .trim_end_matches(".wav")
        .trim_end_matches(".wa")
        .trim_end_matches(".w")
        .trim_end_matches(['.', '_', ' '])
        .to_string();
    let mut c = split(d.get(0x800..).context("no sound")?, channels, interleave);
    c.iter_mut().for_each(|c| c.truncate(size / 16 * 28));
    let mut tags = vec![("TITLE", name.clone())];
    let mut info = json!({"name": name});
    if loops != u32::MAX {
        tags.push(("LOOPSTART", loops.to_string()));
        tags.push(("LOOPLENGTH", (c[0].len() as u32).saturating_sub(loops).to_string()));
        info["loop"] = json!(loops as f32 / rate as f32);
    }
    let file = format!("music/{id:02}_{}.ogg", name.replace(' ', "_"));
    info["seconds"] = json!(ogg(out, &file, &c, rate, &tags)?);
    info["file"] = json!(file);
    Ok(info)
}

/// The files of a group of sounds, written side by side.
fn group(out: &dyn Vfs, kind: &str, name: String, folder: &str, sounds: Vec<(Vec<Vec<f32>>, u32)>) -> Result<Value> {
    let files = sounds
        .par_iter()
        .enumerate()
        .map(|(i, (c, rate))| {
            let file = format!("sounds/{folder}/{i:02}.ogg");
            let seconds = ogg(out, &file, c, *rate, &[])?;
            Ok(json!({"file": file, "seconds": seconds}))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({"kind": kind, "name": name, "files": files}))
}

/// Bank n of file 6: 0..33 the fighters, 33..36 and 53..55 the common effects, 36..53 the arenas.
pub fn bank(disc: &Disc, n: u32, out: &dyn Vfs) -> Result<Value> {
    let heads = disc.read(6)?.context("no bank headers")?;
    let h = *sections(&heads)?.get(n as usize).context("no such bank")?;
    if !h.starts_with(b"PHDp") {
        bail!("not a bank header");
    }
    let (file, kind, name, folder) = match n {
        0..33 => {
            let f = &FIGHTERS[n as usize];
            (239 + 11 * f.1.start, "Battle voices", f.0.to_string(), format!("battle_{n:02}"))
        }
        36..53 => (
            1112 + 4 * (n - 36),
            "Arena effects",
            crate::arena::NAMES[n as usize - 36].into(),
            format!("arena_{:02}", n - 36),
        ),
        _ => (
            [8, 11, 10, 80, 9][if n < 36 { n - 33 } else { n - 50 } as usize],
            "Common effects",
            format!("Bank {n}"),
            format!("common_{n}"),
        ),
    };
    let d = disc.read(file)?.context("no such file")?;
    if u32_at(h, 12)? as usize != d.len() {
        bail!("file {file} is not the header's bank");
    }
    let sounds = (0..u32_at(h, 8)? as usize & 0xffff)
        .map(|i| {
            let r = 0x10 + 0x50 * i;
            let (pitch, size, at) =
                (u32_at(h, r + 0x18)? & 0xffff, u32_at(h, r + 0x38)? as usize, u32_at(h, r + 0x3c)? as usize);
            let rate = if pitch == 0x759 { 22050 } else { pitch * 48000 / 4096 };
            Ok((mono(d.get(at..at + size).context("sound is outside its bank")?), rate))
        })
        .collect::<Result<Vec<_>>>()?;
    group(out, kind, name, &folder, sounds)
}

fn speech(disc: &Disc, id: u32) -> Result<Vec<(Vec<Vec<f32>>, u32)>> {
    let d = disc.read(id)?.context("no such file")?;
    Ok(sections(&d)?.into_iter().filter(|s| !s.is_empty()).map(|s| (mono(s), SPEECH_RATE)).collect())
}

/// Fighter n's lines before and after a match; the animals, Mokujin and Jack-5 have none.
pub fn lines(disc: &Disc, n: u32, out: &dyn Vfs) -> Result<Option<Value>> {
    let f = &FIGHTERS[n as usize];
    if disc.asset(238 + 11 * f.1.start)?.is_none() {
        return Ok(None);
    }
    group(out, "Fighter lines", f.0.into(), &format!("lines_{n:02}"), speech(disc, 238 + 11 * f.1.start)?).map(Some)
}
pub fn prologue(disc: &Disc, n: u32, out: &dyn Vfs) -> Result<Value> {
    group(out, "Prologues", FIGHTERS[n as usize].0.into(), &format!("prologue_{n:02}"), speech(disc, PROLOGUES + n)?)
}
pub fn scene(disc: &Disc, id: u32, out: &dyn Vfs) -> Result<Value> {
    let n = id - SCENES.start;
    group(out, "Story scenes", format!("Scene {n}"), &format!("scene_{n:03}"), speech(disc, id)?)
}

/// A movie's video and sound streams.
fn demux(d: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    let (mut video, mut sound) = (Vec::with_capacity(d.len()), Vec::new());
    for b in d.as_chunks::<0x4800>().0 {
        let data = b.get(0x40..0x40 + u32_at(b, 8)? as usize).context("movie block is longer than it can be")?;
        match u32_at(b, 0)? {
            0 => video.extend_from_slice(data),
            1 => sound.extend_from_slice(data),
            k => bail!("movie block of unknown kind {k}"),
        }
    }
    Ok((video, sound))
}

/// Whose ending each movie from 5 on is, told by watching them.
const ENDINGS: [usize; 32] = [
    30, 31, 26, 15, 16, 10, 17, 18, 2, 5, 23, 0, 1, 6, 28, 8, 19, 3, 11, 25, 14, 4, 27, 21, 13, 12, 24, 32, 29, 22, 20,
    7,
];

/// Writes an H.264 MP4 from a video in one of ffmpeg's formats, 29.97 a second, and two channels of 44100 Hz sound or none.
pub fn mp4(video: &[u8], format: &str, sound: &[Vec<f32>], out: &dyn Vfs, file: &str) -> Result<()> {
    // ffmpeg needs files of its own
    let to = std::env::temp_dir().join(format!("t5_{}_{}", std::process::id(), file.replace('/', "_")));
    let (raw, pcm) = (to.with_extension("raw"), to.with_extension("pcm"));
    std::fs::write(&raw, video)?;
    let mut ff = Command::new("ffmpeg");
    ff.args(["-hide_banner", "-loglevel", "error", "-y"]);
    if format != "mpeg" {
        ff.args(["-r", "30000/1001"]); // a program stream has times of its own
    }
    ff.args(["-f", format, "-i"]).arg(&raw);
    if let [l, r] = sound
        && !l.is_empty()
    {
        std::fs::write(
            &pcm,
            l.iter().zip(r).flat_map(|(l, r)| [*l, *r]).flat_map(f32::to_le_bytes).collect::<Vec<u8>>(),
        )?;
        ff.args(["-f", "f32le", "-ar", "44100", "-ac", "2", "-i"]).arg(&pcm);
    }
    let r = ff
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "fast",
            "-crf",
            "18",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-movflags",
            "+faststart",
        ])
        .arg(&to)
        .output()
        .context("ffmpeg is needed for the movies (brew install ffmpeg)");
    std::fs::remove_file(&raw)?;
    let _ = std::fs::remove_file(&pcm); // there is none without sound
    let r = r?;
    if !r.status.success() {
        let _ = std::fs::remove_file(&to); // it may not have come that far
        bail!("ffmpeg: {}", String::from_utf8_lossy(&r.stderr));
    }
    let film = std::fs::read(&to)?;
    std::fs::remove_file(&to)?;
    out.write(file, &film)
}

pub fn movie(disc: &Disc, id: u32, out: &dyn Vfs) -> Result<Value> {
    let mut d = disc.raw(true, disc.movie(id)?.context("no such file")?)?;
    crate::archive::decrypt(id, &mut d);
    let (video, sound) = demux(&d)?;
    drop(d);
    let file = format!("movies/{id:02}.mp4");
    let c = split(&sound, 2, 0x2200);
    mp4(&video, "mpegvideo", &c, out, &file)?;
    let name = match id {
        20 => "Ending: Christie Monteiro, Eddy Gordo".into(),
        5..37 => format!("Ending: {}", FIGHTERS[ENDINGS[id as usize - 5]].0),
        1 => "Opening".into(),
        2 | 4 => format!("Title {}", id / 2),
        3 => "Opening 2".into(),
        37..42 => format!("Jinpachi {}", id - 36),
        _ => format!("Opening {}", id - 39),
    };
    Ok(json!({"file": file, "name": name, "seconds": c[0].len() as f32 / 44100.0}))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn every_fighter_has_an_ending() {
        let mut e = ENDINGS.to_vec();
        e.push(9); // Eddy shares Christie's
        e.sort();
        assert_eq!(e, (0..33).collect::<Vec<_>>());
    }

    #[test]
    fn adpcm_frames() {
        // filter 0, shift 12 - 4: the samples 1, -1, 1, -1.. times 16; then filter 1 with zero input decays by 60 / 64
        let mut d = vec![8u8, 0];
        d.extend([0xf1; 14]);
        d.extend([0x1c, 0]);
        d.extend([0; 14]);
        let c = mono(&d);
        assert_eq!(c[0].len(), 56);
        assert_eq!([c[0][0], c[0][1], c[0][28], c[0][29]].map(|x| (x * 32768.0) as i32), [16, -16, -15, -15]);
    }

    #[test]
    fn movie_blocks() {
        let mut d = vec![0u8; 0x9000];
        (d[8], d[0x40], d[0x41]) = (2, 7, 8);
        (d[0x4800], d[0x4808], d[0x4840]) = (1, 1, 9);
        assert_eq!(demux(&d).unwrap(), (vec![7, 8], vec![9]));
        d[0] = 5;
        assert!(demux(&d).is_err());
    }
}
