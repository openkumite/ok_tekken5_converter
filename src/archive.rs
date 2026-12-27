//! The game's two archives. TK5DATA1.BIN holds the assets, TK5DATA0.BIN the movies. Their index is inside the main
//! program, which is itself LZ-packed in TK5DATA3.BIN.
use crate::lz;
use anyhow::{Context, Result, bail, ensure};
use ok_converter_common::disc::Iso;
use ok_converter_common::io::DiscFile;
use std::sync::Mutex;

const SECTOR: u64 = 2048;
/// The main program's load address, and the addresses of its tables (USA SLUS-21059).
const BASE: usize = 0x1f0180;
const INDEX1: (usize, usize) = (0x46b730, 0x623);
const INDEX0: (usize, usize) = (0x46e848, 0x2e);
const SUMS1: usize = 0x46e9b8;
/// The assets that are music.
pub const MUSIC: std::ops::Range<u32> = 30..72;

#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub sector: u32,
    pub size: u32,
}

pub struct Disc {
    iso: Mutex<Iso>,
    /// The archives' first sectors and sizes.
    data0: (u32, u32),
    data1: (u32, u32),
    data2: (u32, u32),
    data3: (u32, u32),
    pub program: Vec<u8>,
}

/// `n` bytes from byte `at` of the file at sector `lba`.
fn bytes(iso: &mut Iso, lba: u32, at: u64, n: usize) -> Result<Vec<u8>> {
    let (skip, first) = ((at % SECTOR) as usize, u32::try_from(at / SECTOR)?);
    let mut d = iso.read_file(lba.saturating_add(first), u32::try_from(skip + n)?)?;
    ensure!(d.len() == skip + n, "the disc image is cut short at sector {lba}");
    d.drain(..skip);
    Ok(d)
}

/// XORs with x -> 5x + 3, started again from the file's id in every sector.
pub fn decrypt(id: u32, data: &mut [u8]) {
    for sector in data.chunks_mut(SECTOR as usize) {
        let mut key = id;
        for w in sector.chunks_mut(4) {
            for (b, k) in w.iter_mut().zip(key.to_le_bytes()) {
                *b ^= k;
            }
            key = key.wrapping_mul(5).wrapping_add(3);
        }
    }
}

impl Disc {
    /// `src`: the disc's data track.
    pub fn open(src: &dyn DiscFile) -> Result<Disc> {
        let wrong = || format!("{} is not Tekken 5 (USA), SLUS-21059", src.name());
        let mut iso = Iso::open(src)?;
        let (lba, size) = iso.find("SYSTEM.CNF").with_context(wrong)?;
        let boot = iso.read_file(lba, size)?;
        if !String::from_utf8_lossy(&boot).contains("SLUS_210.59") {
            bail!(wrong());
        }
        let [data0, data1, data2, data3] =
            [0, 1, 2, 3].map(|n| iso.find(&format!("TK5DATA{n}.BIN")).with_context(wrong));
        let (data0, data1, data2, data3) = (data0?, data1?, data2?, data3?);
        // TK5DATA3: u32 count, then (offset, size) pairs; the sixth is the main program
        let head = bytes(&mut iso, data3.0, 4 + 5 * 8, 8)?;
        let packed = bytes(&mut iso, data3.0, u32_at(&head, 0)? as u64, u32_at(&head, 4)? as usize)?;
        let program = lz::unpack(&packed).context("unpacking the main program")?;
        Ok(Disc { iso: Mutex::new(iso), data0, data1, data2, data3, program })
    }

    /// Bytes of the main program at a RAM address.
    pub fn at(&self, va: usize, len: usize) -> Result<&[u8]> {
        va.checked_sub(BASE)
            .and_then(|o| self.program.get(o..o + len))
            .with_context(|| format!("no program data at {va:#x}"))
    }

    fn entry(&self, table: (usize, usize), id: u32) -> Result<Option<Entry>> {
        if id as usize >= table.1 {
            bail!("no file {id}");
        }
        let r = self.at(table.0 + 8 * id as usize, 8)?;
        let e = Entry { sector: u32_at(r, 0)?, size: u32_at(r, 4)? };
        Ok((e.size != 0 && e.size != u32::MAX).then_some(e))
    }

    pub fn asset(&self, id: u32) -> Result<Option<Entry>> {
        self.entry(INDEX1, id)
    }
    pub fn movie(&self, id: u32) -> Result<Option<Entry>> {
        self.entry(INDEX0, id)
    }
    pub fn asset_ids(&self) -> std::ops::Range<u32> {
        0..INDEX1.1 as u32
    }

    /// Part n of TK5DATA3, as stored.
    pub fn part(&self, n: usize) -> Result<Vec<u8>> {
        let mut iso = self.iso.lock().map_err(|_| anyhow::anyhow!("disc reader lost"))?;
        let r = bytes(&mut iso, self.data3.0, 4 + 8 * n as u64, 8)?;
        bytes(&mut iso, self.data3.0, u32_at(&r, 0)? as u64, u32_at(&r, 4)? as usize)
    }

    /// TK5DATA2, Devil Within's archive.
    pub fn devil(&self) -> Result<Vec<u8>> {
        let mut iso = self.iso.lock().map_err(|_| anyhow::anyhow!("disc reader lost"))?;
        bytes(&mut iso, self.data2.0, 0, self.data2.1 as usize)
    }

    /// Bytes as stored: the music (NPSF) is not encrypted.
    pub fn raw(&self, movie: bool, e: Entry) -> Result<Vec<u8>> {
        let f = if movie { self.data0 } else { self.data1 };
        if e.sector as u64 * SECTOR + e.size as u64 > f.1 as u64 {
            bail!("the file at sector {:#x} is outside its archive", e.sector);
        }
        let mut iso = self.iso.lock().map_err(|_| anyhow::anyhow!("disc reader lost"))?;
        bytes(&mut iso, f.0, e.sector as u64 * SECTOR, e.size as usize)
    }

    /// An asset, decrypted and checked against the game's own checksum; `None` where the index has a gap.
    pub fn read(&self, id: u32) -> Result<Option<Vec<u8>>> {
        let Some(e) = self.asset(id)? else { return Ok(None) };
        let mut d = self.raw(false, e)?;
        decrypt(id, &mut d);
        let want = u32_at(self.at(SUMS1 + 4 * id as usize, 4)?, 0)?;
        let sum = d.as_chunks::<4>().0.iter().fold(0u32, |s, w| s.wrapping_add(u32::from_le_bytes(*w)));
        if sum != want {
            bail!("file {id}: checksum {sum:08x}, the game expects {want:08x}");
        }
        Ok(Some(d))
    }
}

pub fn u32_at(d: &[u8], o: usize) -> Result<u32> {
    let b = d.get(o..o + 4).with_context(|| format!("no u32 at {o:#x}"))?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// A section container: u32 count, then `count` pairs of (u32 offset, u32 size).
pub fn sections(d: &[u8]) -> Result<Vec<&[u8]>> {
    let n = u32_at(d, 0)? as usize;
    if n == 0 || n > 4096 {
        bail!("not a section container");
    }
    (0..n)
        .map(|i| {
            let (o, s) = (u32_at(d, 4 + 8 * i)? as usize, u32_at(d, 8 + 8 * i)? as usize);
            d.get(o..o + s).with_context(|| format!("section {i} is outside the file"))
        })
        .collect()
}
