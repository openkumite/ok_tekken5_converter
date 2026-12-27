//! The disc's music, and the PS-ADPCM all its sound is in.
//!
//! Music: DATA1 files 30.., Namco's "NPSF": +4 version, +8 bytes a channel, +0xc channels, +0x10 interleave, +0x14 the
//! sample it loops to (u32::MAX: does not), +0x18 rate, +0x34 name; PS-ADPCM from 0x800. Not encrypted.
use crate::archive::{Disc, u32_at};
use anyhow::{Context, Result, bail};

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
pub fn split(d: &[u8], channels: usize, interleave: usize) -> Vec<Vec<f32>> {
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

pub struct Song {
    pub name: String,
    pub channels: Vec<Vec<f32>>,
    pub rate: u32,
    /// The sample it loops to, if it does.
    pub from: Option<u32>,
}

/// The song in file `id`.
pub fn song(disc: &Disc, id: u32) -> Result<Song> {
    stream(&disc.raw(false, disc.asset(id)?.context("no such file")?)?)
}

/// An NPSF stream.
pub fn stream(d: &[u8]) -> Result<Song> {
    if !d.starts_with(b"NPSF") {
        bail!("not an NPSF stream");
    }
    let at = |o| u32_at(d, o);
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
    Ok(Song { name, channels: c, rate, from: (loops != u32::MAX).then_some(loops) })
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
