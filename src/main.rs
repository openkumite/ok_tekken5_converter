//! `t5_convert convert DISC OUT [--only KINDS]`, `t5_convert pack DISC PACK`, `t5_convert view OUT` and `t5_convert dump DISC OUT` (README.md).

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use ok_converter_common::io::{Ctx, StdFs, Vfs, print_line};
use ok_tekken5_converter::{arcade, archive, arena, character, devil, media, pack, server, tim2};
use rayon::prelude::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Decrypt every file of the asset archive to OUT/NNNN.bin and check it (for research)
    Dump { disc: PathBuf, out: PathBuf },
    /// Convert the disc image (.iso, .chd, .cue.. or an archive that holds one) to OUT, with a viewer
    Convert {
        disc: PathBuf,
        out: PathBuf,
        /// Only these: characters, arenas, music, sounds, textures, movies, arcade, devil (comma-separated)
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
    },
    /// Write OpenKumite's pack to PACK: fighters, arenas, pictures and music (no move lists yet, so it cannot be played)
    Pack {
        disc: PathBuf,
        pack: PathBuf,
        /// Parts to leave out: music
        #[arg(long, value_delimiter = ',')]
        skip: Vec<String>,
    },
    /// Serve OUT to this computer's browser
    View {
        out: PathBuf,
        #[arg(long, default_value_t = 8055)]
        port: u16,
    },
}

const KINDS: [&str; 8] = ["characters", "arenas", "music", "sounds", "textures", "movies", "arcade", "devil"];

const VIEWER: [(&str, &str); 9] = [
    ("index.html", include_str!("../viewer/index.html")),
    ("viewer/app.js", include_str!("../viewer/app.js")),
    ("viewer/style.css", include_str!("../viewer/style.css")),
    ("viewer/vendor/three.module.js", include_str!("../viewer/vendor/three.module.js")),
    ("viewer/vendor/three.core.js", include_str!("../viewer/vendor/three.core.js")),
    ("viewer/vendor/addons/loaders/GLTFLoader.js", include_str!("../viewer/vendor/addons/loaders/GLTFLoader.js")),
    (
        "viewer/vendor/addons/controls/OrbitControls.js",
        include_str!("../viewer/vendor/addons/controls/OrbitControls.js"),
    ),
    (
        "viewer/vendor/addons/utils/BufferGeometryUtils.js",
        include_str!("../viewer/vendor/addons/utils/BufferGeometryUtils.js"),
    ),
    ("viewer/vendor/addons/utils/SkeletonUtils.js", include_str!("../viewer/vendor/addons/utils/SkeletonUtils.js")),
];

/// The game of a disc image; an archive is unpacked into a temporary file in OUT first.
fn open(disc: &Path, out: &Path) -> Result<archive::Disc> {
    std::fs::create_dir_all(out)?;
    let image = ok_converter_common::disc::Disc::open_path_in(disc, out, &print_line)?;
    archive::Disc::open(image.data()?)
}

fn dump(disc: &Path, out: &Path) -> Result<()> {
    let disc = open(disc, out)?;
    let out = StdFs(out.into());
    out.write("program.bin", &disc.program)?;
    let r: Vec<Result<bool>> = disc
        .asset_ids()
        .into_par_iter()
        .map(|id| {
            let Some(e) = disc.asset(id)? else { return Ok(false) };
            let raw = disc.raw(false, archive::Entry { sector: e.sector, size: e.size.min(4) })?;
            if raw == b"NPSF" {
                return Ok(false); // music
            }
            let Some(d) = disc.read(id)? else { return Ok(false) };
            if e.size < 0x2000000 {
                out.write(&format!("{id:04}.bin"), &d)?;
            }
            Ok(true)
        })
        .collect();
    let ok = r.iter().filter(|r| matches!(r, Ok(true))).count();
    for e in r.iter().filter_map(|r| r.as_ref().err()) {
        eprintln!("{e:#}");
    }
    println!("{ok} files match their checksum, {} do not", r.iter().filter(|r| r.is_err()).count());
    Ok(())
}

/// Runs `f` for each number on all cores and prints what failed. Returns the manifest records, in order.
fn each<R>(kind: &str, ids: std::ops::Range<u32>, f: impl Fn(u32) -> Result<R> + Sync) -> Vec<Value>
where
    Option<Value>: From<R>,
    R: Send,
{
    let r: Vec<_> = ids.into_par_iter().map(|n| (n, f(n))).collect();
    let mut out = Vec::new();
    for (n, r) in r {
        match r {
            Ok(v) => out.extend(Option::from(v)),
            Err(e) => eprintln!("{kind} {n}: FAILED {e:#}"),
        }
    }
    println!("{kind}: {}", out.len());
    out
}

fn convert(disc: &Path, out: &Path, only: &[String]) -> Result<()> {
    if let Some(k) = only.iter().find(|k| !KINDS.contains(&k.as_str())) {
        bail!("unknown kind {k}; there are {}", KINDS.join(", "));
    }
    let disc = &open(disc, out)?;
    let dir = out;
    let out = &StdFs(out.into());
    let want = |k: &str| only.is_empty() || only.iter().any(|o| o == k);
    // a run with --only keeps the other kinds' records
    let list = "manifest.json";
    let mut m: Value = out.read(list).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(json!({}));
    if want("characters") {
        let r = each("characters", 0..character::COSTUMES, |n| Ok(json!(character::export(disc, n, out)?)));
        m["characters"] = r.iter().map(|r| r[0].clone()).collect();
        m["items"] = r.iter().flat_map(|r| r[1].as_array().cloned().unwrap_or_default()).collect();
    }
    if want("arenas") {
        m["arenas"] = json!(each("arenas", 0..arena::ARENAS, |n| arena::export(disc, n, out)));
    }
    if want("music") {
        m["music"] = json!(each("music", archive::MUSIC, |n| media::music(disc, n, out)));
    }
    if want("sounds") {
        m["sounds"] = json!(
            [
                each("sound banks", 0..media::BANKS, |n| media::bank(disc, n, out)),
                each("fighter lines", 0..33, |n| media::lines(disc, n, out)),
                each("prologues", 0..32, |n| media::prologue(disc, n, out)),
                each("story scenes", media::SCENES, |n| media::scene(disc, n, out)),
            ]
            .concat()
        );
    }
    if want("textures") {
        m["textures"] = json!(each("texture files", disc.asset_ids(), |n| tim2::export(disc, n, out)));
    }
    if want("movies") {
        // ffmpeg uses several cores itself
        let few = rayon::ThreadPoolBuilder::new().num_threads(4).build()?;
        m["movies"] = json!(few.install(|| each("movies", media::MOVIES, |n| media::movie(disc, n, out))));
    }
    if want("arcade") {
        let items = arcade::items(disc)?;
        m["arcade"] =
            json!(each("arcade games", 0..items.len() as u32, |n| arcade::export(&items[n as usize], n as usize, out)));
    }
    if want("devil") {
        m["devil"] = json!(devil::export(disc, out)?);
    }
    out.write(list, &serde_json::to_vec(&m)?)?;
    for (name, text) in VIEWER {
        out.write(name, text.as_bytes())?;
    }
    println!("done; see it with: t5_convert view {}", dir.display());
    Ok(())
}

fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Dump { disc, out } => dump(&disc, &out),
        Cmd::Convert { disc, out, only } => convert(&disc, &out, &only),
        Cmd::Pack { disc, pack: dir, skip } => {
            std::fs::create_dir_all(&dir)?;
            let image = ok_converter_common::disc::Disc::open_path_in(&disc, &dir, &print_line)?;
            let jobs = std::thread::available_parallelism().map_or(1, |n| n.get());
            let ctx = Ctx { out: &StdFs(dir), log: &print_line, jobs };
            pack::convert(&ctx, image.data()?, &skip.iter().map(String::as_str).collect::<Vec<_>>())
        }
        Cmd::View { out, port } => server::run(&out, port),
    }
}
