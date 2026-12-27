//! The pack for OpenKumite, laid out as Tekken 4's (ok_tekken4_converter's pack.rs), files under `assets/`:
//!
//! ```text
//! manifest.json               {"pack": "t5", "format": FORMAT, "source": {"image", "disc", "release"}, "skipped",
//!                             "stages": [{"id", "name", "file", "parts" (debris without a place)..}],
//!                             "fighters": [{"id", "name", "file", "clips"..}], "items", "pictures",
//!                             "music": [{"id", "name", "file", "seconds", "loop_start" (seconds; null: does not loop)}]}
//! assets/t5/arenas/NN.glb     arena NN (arena.rs)
//! assets/t5/characters/NN.glb costume NN with every motion as a clip (character.rs)
//! assets/t5/items/NN_ITEM.glb a customization item of costume NN
//! assets/t5/textures/*.png    menu and effect pictures (tim2.rs)
//! assets/t5/music/NN.flac     song NN (sound.rs)
//! ```
//!
//! shortcut: no move lists, hit data, walls or CPU tables, so OpenKumite cannot play it; add them once they are decoded.
use crate::archive::{Disc, MUSIC};
use crate::{arena, character, sound, tim2};
use anyhow::{Context, Result, anyhow, ensure};
use ok_converter_common::io::{Ctx, DiscFile, Sub, Vfs};
use ok_converter_common::psx::{Pcm, flac};
use serde_json::{Value, json};
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

pub const FORMAT: u32 = 1;
pub const KIND: &str = "t5";
/// What a conversion can leave out (`skip`), and about how many bytes it is.
pub const OPTIONAL: [(&str, u64); 1] = [("music", 700_000_000)];
const PREFIX: &str = "assets/t5";

/// `f` of each number, on `jobs` threads (1: this one), in order; the first error ends it. The readers index the
/// disc's data directly, so a panic in them is an error too.
fn each<R: Send>(jobs: usize, ids: Range<u32>, f: impl Fn(u32) -> Result<R> + Sync) -> Result<Vec<R>> {
    let next = AtomicU32::new(ids.start);
    let work = || -> Result<Vec<(u32, R)>> {
        let mut done = Vec::new();
        loop {
            let n = next.fetch_add(1, Relaxed);
            if n >= ids.end {
                return Ok(done);
            }
            let r = catch_unwind(AssertUnwindSafe(|| f(n))).unwrap_or_else(|_| Err(anyhow!("unexpected data")));
            if r.is_err() {
                next.store(ids.end, Relaxed);
            }
            done.push((n, r.with_context(|| format!("number {n}"))?));
        }
    };
    let mut all = if jobs <= 1 {
        work()?
    } else {
        std::thread::scope(|s| {
            let threads: Vec<_> = (0..jobs).map(|_| s.spawn(work)).collect();
            let each = threads.into_iter().map(|t| t.join().unwrap_or_else(|_| Err(anyhow!("a thread stopped"))));
            each.collect::<Result<Vec<_>>>()
        })?
        .into_iter()
        .flatten()
        .collect()
    };
    all.sort_by_key(|r| r.0);
    Ok(all.into_iter().map(|r| r.1).collect())
}

/// A record, its files' paths made the pack's.
fn placed(mut v: Value) -> Value {
    match &mut v {
        Value::Array(a) => a.iter_mut().for_each(|x| *x = placed(x.take())),
        Value::Object(o) => {
            for (key, x) in o.iter_mut() {
                *x = match x {
                    Value::String(p) if ["file", "parts", "portrait"].contains(&key.as_str()) => {
                        json!(format!("t5/{p}"))
                    }
                    _ => placed(x.take()),
                };
            }
        }
        _ => {}
    }
    v
}

fn record(id: u32, v: Value) -> Value {
    let mut v = placed(v);
    v["id"] = json!(id);
    v
}

fn music(disc: &Disc, id: u32, out: &dyn Vfs) -> Result<Value> {
    let s = sound::song(disc, id)?;
    let len = s.channels.first().map_or(0, Vec::len);
    let samples = (0..len).flat_map(|i| s.channels.iter().map(move |c| (c[i] * 32768.0) as i16)).collect();
    let file = format!("music/{id:02}.flac");
    out.write(&file, &flac(&Pcm { rate: s.rate, channels: s.channels.len() as u16, samples })?)?;
    let seconds = |n: u32| n as f64 / s.rate as f64;
    Ok(json!({"name": s.name, "file": file, "seconds": seconds(len as u32), "loop_start": s.from.map(seconds)}))
}

/// Writes the pack of the disc whose data track is `src`, in place of an earlier one, without the parts `skip` names.
pub fn convert(ctx: &Ctx, src: &dyn DiscFile, skip: &[&str]) -> Result<()> {
    if let Some(s) = skip.iter().find(|s| !OPTIONAL.iter().any(|o| o.0 == **s)) {
        return Err(anyhow!("cannot leave out {s:?}; the parts that can be are {:?}", OPTIONAL.map(|o| o.0)));
    }
    let disc = &Disc::open(src)?;
    ctx.out.remove_all("manifest.json")?;
    ctx.out.remove_all(PREFIX)?;
    let out = &Sub { inner: ctx.out, prefix: PREFIX.into() };
    let stages = each(ctx.jobs, 0..arena::ARENAS, |n| Ok(record(n, arena::export(disc, n, out)?)))?;
    ctx.log(&format!("arenas: {}", stages.len()));
    let (mut fighters, mut items) = (Vec::new(), Vec::new());
    for (f, i) in each(ctx.jobs, 0..character::COSTUMES, |n| {
        let (fighter, items) = character::export(disc, n, out)?;
        Ok((record(n, fighter), items.into_iter().map(placed).collect::<Vec<_>>()))
    })? {
        fighters.push(f);
        items.extend(i);
    }
    ctx.log(&format!("fighters: {}, items: {}", fighters.len(), items.len()));
    let pictures = each(ctx.jobs, disc.asset_ids(), |n| tim2::export(disc, n, out))?;
    let pictures: Vec<Value> = pictures.into_iter().flatten().map(placed).collect();
    ctx.log(&format!("picture files: {}", pictures.len()));
    let mut songs = Vec::new();
    if !skip.contains(&"music") {
        songs = each(ctx.jobs, MUSIC, |n| Ok(record(n, music(disc, n, out)?)))?;
        ctx.log(&format!("music: {}", songs.len()));
    }
    ensure!(!stages.is_empty() && !fighters.is_empty(), "nothing converted");
    // last: a pack with a manifest is a whole one
    let manifest = json!({
        "pack": KIND, "format": FORMAT, "source": {"image": src.name(), "disc": "SLUS-21059", "release": "USA"},
        "stages": stages, "fighters": fighters, "items": items, "pictures": pictures, "music": songs, "skipped": skip,
    });
    ctx.out.write("manifest.json", &serde_json::to_vec(&manifest)?)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn threads_keep_order_and_report_what_fails() {
        for jobs in [1, 4] {
            assert_eq!(each(jobs, 5..50, |n| Ok(n * 2)).unwrap(), (5..50).map(|n| n * 2).collect::<Vec<_>>());
            assert!(each(jobs, 0..50, |n| if n == 7 { Err(anyhow!("bad")) } else { Ok(n) }).is_err());
            assert!(
                each(jobs, 0..50, |n| [1, 2][n as usize].try_into().map_err(|_| anyhow!("")).map(|x: u32| x)).is_err()
            );
        }
    }

    #[test]
    fn paths_are_the_packs() {
        let v = record(3, json!({"file": "a/1", "parts": ["name"], "portrait": null, "files": [{"file": "b/2"}]}));
        let want =
            json!({"id": 3, "file": "t5/a/1", "parts": ["name"], "portrait": null, "files": [{"file": "t5/b/2"}]});
        assert_eq!(v, want);
    }
}
