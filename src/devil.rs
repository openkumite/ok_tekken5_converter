//! Devil Within, the adventure mode: a program of its own (part 4 of TK5DATA3) with its own archive, TK5DATA2.BIN.
//!
//! Archive: not encrypted; its index is in the program: 326 records of 16 bytes (u32 name, u32 offset, u32 size, u32).
//! Pak: "BDPK", u32 count, then from 0x80 records of 0x80 bytes: "BD", u16, u32 id, u32 size, u32 0, u32 offset, name.
//! What the paks hold goes by its name: `obj_bg_` pieces of rooms and `obj_obj_` things and characters (`nud`), `nut_`
//! textures (`tim2`), `gym_` motions, `snd_` sounds, `bhb_` scripts, `asb_`/`ast_` 2D animations.
//!
//! Room (.evb): u32s from +0x10: offset table, count, base, size; the table's offsets run from the base. A node: u32 name,
//! u32 type, u32 pairs, u32 size, then (u32 key, u32 value) pairs. Keys 1..=0x10 are its matrix, in the room, not in its
//! parent; 0x1b6.. the fog: colour, near and far.
//!
//! Motion ("gym"): u16 0, u16 tracks, u16 frames, u16 bytes a key; +0xc flags (0x20000000: a key every other frame);
//! +0x20 offsets of the tracks, their children and the keys. A track: u16 parent, u16, u16 type (low 4 bits: 0xb
//! position, 7 rotation, 3 size), u16 bone, u32 offset in the key. Positions and sizes are 3 x f32, rotations 3 x i16
//! turned Z * Y * X. The `gym_init_` files are the skeletons: one key of three tracks a bone.
use crate::archive::{Disc, u32_at};
use crate::glb::Glb;
use crate::math::{V3, euler_zyx, quat};
use crate::media::{group, save, sounds};
use crate::skeleton::Bone;
use crate::tim2::{self, Picture};
use crate::{arena, nud, sound};
use anyhow::{Context, Result, bail, ensure};
use ok_converter_common::io::Vfs;
use rayon::prelude::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The program's load address (less its place in the file), and the addresses of the archive's index and names.
const BASE: usize = 0xff000;
const INDEX: (usize, usize) = (0x362904, 326);
const NAMES: usize = 0x363d60;

const LEVELS: [(&str, &str); 5] = [
    ("lab_A", "1 Laboratory A"),
    ("lab_B", "2 Laboratory B"),
    ("egy_A", "3 Egypt"),
    ("blu_A", "4 Blue Ruins A"),
    ("blu_B", "5 Blue Ruins B"),
];
const CHARACTERS: [(&str, &str); 18] = [
    ("jin", "Jin"),
    ("devil", "Devil Jin"),
    ("boss1", "Boss 1"),
    ("boss2", "Boss 2"),
    ("boss3", "Boss 3"),
    ("boss5", "Boss 5"),
    ("tk_standard1", "Soldier, standard 1"),
    ("tk_standard2", "Soldier, standard 2"),
    ("tk_speed1", "Soldier, fast"),
    ("tk_tricky1", "Soldier, tricky"),
    ("tk_power1", "Soldier, strong 1"),
    ("tk_power2", "Soldier, strong 2"),
    ("mon_standard1", "Monster, standard 1"),
    ("mon_standard2", "Monster, standard 2"),
    ("mon_speed1", "Monster, fast"),
    ("mon_tricky1", "Monster, tricky"),
    ("mon_power1", "Monster, strong 1"),
    ("mon_power2", "Monster, strong 2"),
];

type Files<'a> = BTreeMap<String, &'a [u8]>;
type Pictures = HashMap<u32, Picture>;

fn text(d: &[u8], o: usize) -> Result<String> {
    let d = d.get(o..).context("name is outside the file")?;
    Ok(String::from_utf8_lossy(&d[..d.iter().position(|&b| b == 0).unwrap_or(d.len())]).into_owned())
}

fn half(d: &[u8], o: usize) -> Result<u16> {
    let b = d.get(o..o + 2).with_context(|| format!("no u16 at {o:#x}"))?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn index<'a>(program: &[u8], data: &'a [u8]) -> Result<Files<'a>> {
    let mut out = Files::new();
    for i in 0..INDEX.1 {
        let r = INDEX.0 - BASE + 16 * i;
        let name = text(program, NAMES - BASE + u32_at(program, r)? as usize)?;
        let (o, n) = (u32_at(program, r + 4)? as usize, u32_at(program, r + 8)? as usize);
        out.insert(name.clone(), data.get(o..o + n).with_context(|| format!("{name} is outside the archive"))?);
    }
    Ok(out)
}

fn unpak(d: &[u8]) -> Result<Files<'_>> {
    ensure!(d.starts_with(b"BDPK"), "not a pak");
    let mut out = Files::new();
    for r in (0..u32_at(d, 4)? as usize).map(|i| 0x80 + 0x80 * i) {
        // the developers' test paks have empty records
        if d.get(r..r + 2) != Some(b"BD") {
            continue;
        }
        let (n, o) = (u32_at(d, r + 8)? as usize, u32_at(d, r + 16)? as usize);
        let name = text(d.get(r..r + 0x80).context("pak record is cut off")?, 0x14)?;
        let f = d.get(o..o + n).with_context(|| format!("{name} is outside its pak"))?;
        out.insert(name, f);
    }
    Ok(out)
}

struct Node {
    name: String,
    kind: u32,
    parent: String,
    values: BTreeMap<u32, u32>,
}

impl Node {
    fn float(&self, key: u32) -> f32 {
        self.values.get(&key).map_or(0.0, |v| f32::from_bits(*v))
    }
}

fn nodes(d: &[u8]) -> Result<Vec<Node>> {
    let (table, count, base) = (u32_at(d, 0x10)? as usize, u32_at(d, 0x14)? as usize, u32_at(d, 0x18)? as usize);
    (0..count)
        .map(|i| {
            let o = base + u32_at(d, table + 4 * i)? as usize;
            let values = (0..u32_at(d, o + 8)? as usize)
                .map(|k| Ok((u32_at(d, o + 16 + 8 * k)?, u32_at(d, o + 20 + 8 * k)?)))
                .collect::<Result<BTreeMap<_, _>>>()?;
            let parent = values.get(&0x32).map_or(Ok(String::new()), |p| text(d, o + *p as usize))?;
            Ok(Node { name: text(d, o + u32_at(d, o)? as usize)?, kind: u32_at(d, o + 4)?, parent, values })
        })
        .collect()
}

/// The models of a placed thing. Rooms call them `bg_X_000012`, `obj_X_000012` and `gim_X_000012`; what moves or breaks
/// has models for its states and parts, of which the first state's are taken.
fn models(node: &Node, have: &Files) -> Vec<String> {
    let name = node.name.rsplit_once('_').filter(|(_, n)| n.len() == 6 && n.parse::<u32>().is_ok());
    let name = name.map_or(node.name.as_str(), |(n, _)| n);
    if node.kind != 4 {
        return Vec::from_iter(Some(format!("obj_{name}")).filter(|m| have.contains_key(m)));
    }
    let name = format!("obj_obj_{}", name.trim_start_matches("gim_"));
    // the letter of a variant, which has its own model only sometimes
    let plain = name.trim_end_matches(['b', 'c']);
    // the key and seal doors p00 wear the model of p01
    let door = plain.replace("_p00", "_p01");
    for n in [name.as_str(), plain, door.as_str()] {
        for whole in [n.to_string(), format!("{n}_d00")] {
            if have.contains_key(&whole) {
                return vec![whole];
            }
        }
        // no whole one: it is made of parts
        let parts: Vec<_> = (0..4).map(|i| format!("{n}_a{i:02}_d00")).filter(|m| have.contains_key(m)).collect();
        if !parts.is_empty() {
            return parts;
        }
    }
    Vec::new()
}

struct Track {
    parent: Option<usize>,
    kind: u16,
    at: usize,
}

struct Motion<'a> {
    d: &'a [u8],
    tracks: Vec<Track>,
    keys: usize,
    fps: f32,
}

impl<'a> Motion<'a> {
    fn parse(d: &'a [u8]) -> Result<Self> {
        let (tracks, frames, stride) = (half(d, 2)? as usize, half(d, 4)? as usize, half(d, 6)? as usize);
        let every_other = u32_at(d, 12)? & 0x2000_0000 != 0;
        let (keys, fps) = if every_other { (frames / 2 + 1, 30.0) } else { (frames, 60.0) };
        let table = u32_at(d, 0x20)? as usize;
        let tracks = (0..tracks)
            .map(|i| {
                let t = table + 16 * i;
                let parent = Some(half(d, t)? as usize).filter(|&p| p != 0xffff);
                let kind = half(d, t + 4)? & 15;
                let at = u32_at(d, t + 8)? as usize;
                ensure!(at + if kind == 7 { 6 } else { 12 } <= stride, "track {i} is outside its key");
                ensure!(parent.is_none_or(|p| p < i), "track {i} comes before its parent");
                Ok(Track { parent, kind, at })
            })
            .collect::<Result<Vec<_>>>()?;
        let start = u32_at(d, 0x28)? as usize;
        let d = d.get(start..start + keys * stride).context("motion is cut off")?;
        ensure!(keys > 0 && !tracks.is_empty(), "empty motion");
        Ok(Motion { d, tracks, keys, fps })
    }

    /// Track `t` in every key; angles in radians.
    fn track(&self, t: usize) -> Vec<V3> {
        let Track { kind, at, .. } = self.tracks[t];
        self.d
            .chunks(self.d.len() / self.keys)
            .map(|k| {
                std::array::from_fn(|c| {
                    if kind == 7 {
                        let o = at + 2 * c;
                        i16::from_le_bytes([k[o], k[o + 1]]) as f32 * std::f32::consts::TAU / 65536.0
                    } else {
                        let o = at + 4 * c;
                        f32::from_le_bytes([k[o], k[o + 1], k[o + 2], k[o + 3]])
                    }
                })
            })
            .collect()
    }

    fn turns(&self, t: usize) -> Vec<[f32; 4]> {
        self.track(t).into_iter().map(|r| quat(euler_zyx(r))).collect()
    }
}

fn skeleton(d: &[u8]) -> Result<Vec<Bone>> {
    let m = Motion::parse(d)?;
    let mut bones = Vec::new();
    for (t, k) in m.tracks.chunks(3).enumerate() {
        ensure!(k.len() == 3 && [k[0].kind, k[1].kind, k[2].kind] == [0xb, 7, 3], "bone {t} has other tracks");
        let [place, turn, size] = [0, 1, 2].map(|i| m.track(3 * t + i)[0]);
        bones.push(Bone { parent: k[0].parent.map(|p| p / 3), t: place, r: turn, size, turn: None });
    }
    Ok(bones)
}

/// Adds a motion as a clip on the joints from node `first`. Returns whether it is one the skeleton has the bones for.
///
/// Everybody's motions have the same tracks: 0 the place, 1 the hips' height, 3.. a rotation each for bones 4.., but
/// 8 the length of the spine. Then come the places hands and feet reach for, made for one size of body, and the toes,
/// which have no bones here. Wings (12 tracks) and tails (4) move on their own.
/// shortcut: the body is not bent to those places, so hands are up to 3 cm off them; do it if grips look wrong.
fn clip(g: &mut Glb, name: &str, m: &Motion, bones: &[Bone], first: usize) -> bool {
    let (mut places, mut turns, mut sizes) = (Vec::new(), Vec::new(), Vec::new());
    match m.tracks.len() {
        27 | 35 => {
            let big = bones[0].size[1];
            places.push((first, m.track(0).into_iter().map(|p| p.map(|x| x * big)).collect()));
            places.push((first + 2, m.track(1)));
            turns.extend((3..25).filter(|&t| m.tracks[t].kind == 7).map(|t| (first + t + 1, m.turns(t))));
        }
        12 if bones.len() >= 32 => {
            for t in 0..6 {
                let bone = 26 + t;
                // the bosses' wings are Devil Jin's, made bigger at the root
                let big = if t % 3 == 0 { bones[bone].size } else { [1.0; 3] };
                let size = m.track(2 * t).into_iter().map(|s| std::array::from_fn(|c| s[c] * big[c]));
                sizes.push((first + bone, size.collect()));
                turns.push((first + bone, m.turns(2 * t + 1)));
            }
        }
        4 if bones.len() >= 36 => turns.extend((0..4).map(|t| (first + 32 + t, m.turns(t)))),
        _ => return false,
    }
    g.clip(name, m.keys, m.fps, &places, &turns, &sizes);
    true
}

fn character(
    paks: &BTreeMap<&str, Files>,
    all: &Files,
    lists: &Files,
    who: usize,
    out: &dyn Vfs,
) -> Result<Vec<Value>> {
    let (code, title) = CHARACTERS[who];
    let model = format!("obj_obj_{code}");
    let mut polys = nud::parse(all.get(&model).context("no model")?)?;
    for p in &mut polys {
        // the colours are light that is added to the lamps', not a tint
        p.colored = false;
        for v in p.strips.iter_mut().flatten() {
            v.color = [0x80; 4];
            // the mesh does not count the skeleton's first bone
            v.bones = v.bones.map(|b| b.saturating_add(1));
        }
    }
    let polys: Vec<_> = polys.iter().collect();
    let used: BTreeSet<u32> = polys.iter().map(|p| p.texture).collect();
    let bones = skeleton(all.get(&format!("gym_init_obj_{code}")).context("no skeleton")?)?;
    // its motions are in the lists of its levels of strength; the heroes' are always loaded
    let mut motions = BTreeSet::new();
    for (_, d) in lists.iter().filter(|(n, _)| n.starts_with(&format!("list/chr_{code}"))) {
        motions.extend(String::from_utf8_lossy(d).split_whitespace().map(|w| w.trim_end_matches(".dat").to_string()));
    }
    if who < 2 {
        motions.extend(paks["common/base.pak"].keys().cloned());
    }
    motions.retain(|m| m.starts_with("gym_") && !m.starts_with("gym_init_") && all.contains_key(m));
    let mut looks: Vec<Pictures> = Vec::new();
    for (pak, files) in paks.iter().filter(|(_, f)| f.contains_key(&model)) {
        let mut look = pictures(paks, pak, files);
        look.retain(|id, _| used.contains(id));
        let same = |a: &Pictures| {
            a.len() == look.len() && a.iter().all(|(i, p)| look.get(i).is_some_and(|q| q.rgba == p.rgba))
        };
        if !looks.iter().any(same) {
            looks.push(look);
        }
    }
    // some rooms name a character whose textures they do not load
    let full = looks.iter().map(HashMap::len).max().unwrap_or(0);
    looks.retain(|l| l.len() == full);
    let count = looks.len();
    looks
        .iter()
        .enumerate()
        .map(|(i, look)| {
            let mut g = Glb::default();
            let (_, skin, first) = g.skeleton(&bones);
            let (mesh, missing) = g.mesh(code, &polys, look, false)?;
            if missing > 0 {
                eprintln!("warning: {code}: {missing} polygons have no texture and are left out");
            }
            let mesh = g.node(json!({"name": code, "mesh": mesh.context("empty model")?, "skin": skin}));
            g.roots.push(mesh);
            let mut clips = Vec::new();
            for name in &motions {
                let m = Motion::parse(all[name]).with_context(|| name.clone())?;
                let short = name.trim_start_matches("gym_");
                if clip(&mut g, short, &m, &bones, first) {
                    clips.push(json!([short, m.keys * 60 / m.fps as usize]));
                }
            }
            let stance = clips
                .iter()
                .find(|c| c[0].as_str().is_some_and(|n| n.contains("kamae") && !n.contains("fly")))
                .map(|c| c[0].clone());
            let file =
                format!("devil/characters/{code}{}.glb", if i > 0 { format!("_{}", i + 1) } else { String::new() });
            out.write(&file, &g.finish()?)?;
            let name = if count > 1 { format!("{title}, look {}", i + 1) } else { title.into() };
            Ok(json!({"kind": "Characters", "name": name, "file": file, "clips": clips, "stance": stance}))
        })
        .collect()
}

/// The textures that are loaded with a pak: those of `common/base.pak`, the pak's own and those of its `_tex` pak.
fn pictures(paks: &BTreeMap<&str, Files>, pak: &str, files: &Files) -> Pictures {
    let tex = pak.replace(".pak", "_tex.pak");
    let own = [paks.get("common/base.pak"), Some(files), paks.get(tex.as_str())];
    own.into_iter()
        .flatten()
        .flat_map(|f| f.iter().filter(|(n, _)| n.starts_with("nut_")))
        .flat_map(|(_, d)| tim2::scan(d))
        .filter_map(|(_, p)| Some((p.id?, p)))
        .collect()
}

fn room(paks: &BTreeMap<&str, Files>, level: (&str, &str), n: u32, evb: &[u8], out: &dyn Vfs) -> Result<Value> {
    let (code, title) = level;
    let pak = format!("area/{code}/{code}_{n:03}.pak");
    let files = paks.get(pak.as_str()).context("no pak")?;
    let mut have = paks.get("common/base.pak").context("no base pak")?.clone();
    have.extend(files.iter().map(|(n, d)| (n.clone(), *d)));
    // collision shapes ("HD51") have a model's name, too
    have.retain(|_, d| d.starts_with(b"NUDP"));
    let pics = pictures(paks, &pak, files);
    let mut g = Glb::default();
    let mut meshes: HashMap<String, Option<usize>> = HashMap::new();
    let mut groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut fog = Value::Null;
    let mut enemies = 0;
    let mut start = None;
    for node in nodes(evb)? {
        let group = match node.kind {
            2 => "rooms",
            // hitCube.. are invisible walls
            3 if !node.name.contains("_hit") => "things",
            4 => "gimmicks",
            17 => "enemies",
            8 if fog.is_null() && node.float(0x1ba) > 0.0 => {
                fog = json!([0x1b6, 0x1b7, 0x1b8, 0x1b9, 0x1ba].map(|k| node.float(k)));
                continue;
            }
            // where the player comes in; the points of a master are a way for something that moves
            16 if !node.parent.starts_with("point_master") => {
                start = start.or(Some([13, 14, 15].map(|k| node.float(k) / 1000.0)));
                continue;
            }
            _ => continue,
        };
        let matrix: [f32; 16] = std::array::from_fn(|k| node.float(k as u32 + 1));
        if node.kind == 17 {
            // where an enemy comes in, for a program that wants to put it there
            enemies += 1;
            let at = g.node(json!({"name": node.name, "matrix": matrix}));
            groups.entry(group).or_default().push(at);
            continue;
        }
        for model in models(&node, &have) {
            let mesh = match meshes.get(&model) {
                Some(m) => *m,
                None => {
                    let polys = nud::parse(have[&model]).with_context(|| model.clone())?;
                    let (m, missing) = g.mesh(&model, &polys.iter().collect::<Vec<_>>(), &pics, true)?;
                    if missing > 0 {
                        eprintln!("warning: {pak}: {model}: {missing} polygons have no texture and are left out");
                    }
                    meshes.insert(model, m);
                    m
                }
            };
            if let Some(mesh) = mesh {
                let at = g.node(json!({"name": node.name, "mesh": mesh, "matrix": matrix}));
                groups.entry(group).or_default().push(at);
            }
        }
    }
    let top: Vec<_> = groups.into_iter().map(|(n, kids)| g.node(json!({"name": n, "children": kids}))).collect();
    let file = format!("devil/rooms/{code}_{n:03}.glb");
    arena::write(g, top, out, &file)?;
    let name = match n {
        5 => "boss".into(),
        6 => "save room".into(),
        7.. => format!("side room {}", n - 6),
        _ => format!("room {n}"),
    };
    Ok(
        json!({"kind": format!("Rooms: {title}"), "name": format!("{title}, {name}"), "file": file, "fog": fog, "enemies": enemies, "start": start}),
    )
}

/// Everything of a level that is not a character or a piece of a room, each at the origin.
fn things(paks: &BTreeMap<&str, Files>, all: &Files, code: &str, title: &str, out: &dyn Vfs) -> Result<Value> {
    let mut pics = Pictures::new();
    for (pak, files) in paks.iter().filter(|(p, _)| p.starts_with("area/") && !p.ends_with("_tex.pak")) {
        // the level's own first: the same number is another picture elsewhere
        for (id, p) in pictures(paks, pak, files) {
            if pak.contains(code) {
                pics.insert(id, p);
            } else {
                pics.entry(id).or_insert(p);
            }
        }
    }
    let mut g = Glb::default();
    let mut top = Vec::new();
    for (name, d) in all.iter().filter(|(n, _)| n.starts_with("obj_obj_")) {
        let short = &name[8..];
        let level = ["lab", "egy", "blu"].iter().find(|l| short.starts_with(**l)).unwrap_or(&"");
        // two files are collision shapes ("HD51")
        if *level != code
            || CHARACTERS.iter().any(|c| c.0 == short)
            || !d.starts_with(b"NUDP")
            || short.contains("_hit")
        {
            continue;
        }
        let polys = nud::parse(d).with_context(|| name.clone())?;
        if let Some(m) = g.mesh(short, &polys.iter().collect::<Vec<_>>(), &pics, true)?.0 {
            top.push(g.node(json!({"name": short, "mesh": m})));
        }
    }
    let file = format!("devil/things/{}.glb", if code.is_empty() { "common" } else { code });
    let count = top.len();
    arena::write(g, top, out, &file)?;
    Ok(json!({"kind": "Things", "name": title, "file": file, "parts": file, "loose": count}))
}

/// Writes OUT/devil/. Returns the manifest records.
pub fn export(disc: &Disc, out: &dyn Vfs) -> Result<Vec<Value>> {
    let data = disc.devil()?;
    let program = crate::lz::unpack(&disc.part(4)?).context("unpacking Devil Within's program")?;
    let files = index(&program, &data)?;
    let mut paks: BTreeMap<&str, Files> = BTreeMap::new();
    for (name, d) in files.iter().filter(|(n, d)| n.ends_with(".pak") && !d.is_empty()) {
        paks.insert(name, unpak(d).with_context(|| name.clone())?);
    }
    let all: Files = paks.values().flatten().map(|(n, d)| (n.clone(), *d)).collect();

    type Job<'a> = Box<dyn Fn() -> Result<Vec<Value>> + Send + Sync + 'a>;
    let mut jobs: Vec<(String, Job)> = Vec::new();
    for level in LEVELS {
        for n in 1..10 {
            if let Some(evb) = files.get(&format!("area/{0}/{0}_{n:03}.evb", level.0)) {
                let paks = &paks;
                jobs.push((format!("{} {n}", level.0), Box::new(move || Ok(vec![room(paks, level, n, evb, out)?]))));
            }
        }
    }
    let shared = (&paks, &all, &files);
    for (i, c) in CHARACTERS.iter().enumerate() {
        jobs.push((c.0.into(), Box::new(move || character(shared.0, shared.1, shared.2, i, out))));
    }
    for (code, title) in [("lab", "Laboratory"), ("egy", "Egypt"), ("blu", "Blue Ruins"), ("", "Items and others")] {
        jobs.push((
            format!("things {code}"),
            Box::new(move || Ok(vec![things(shared.0, shared.1, code, title, out)?])),
        ));
    }
    for (name, d) in files.iter().filter(|(n, _)| n.ends_with(".nps")) {
        let file = name.trim_start_matches("stream/").trim_end_matches(".nps").to_string();
        jobs.push((
            name.clone(),
            Box::new(move || {
                let mut song = sound::stream(d)?;
                song.name = file.trim_start_matches("BGM_").into();
                let mut info = save(song, "devil/music/", out)?;
                info["kind"] = json!("Music");
                Ok(vec![info])
            }),
        ));
    }
    for (name, d) in all.iter().filter(|(n, _)| n.starts_with("snd_")) {
        jobs.push((
            name.clone(),
            Box::new(move || {
                let head = u32_at(d, 8)? as usize >> 16;
                if !d.starts_with(b"P3Dp") || head > d.len() {
                    bail!("not a sound bank");
                }
                let short = &name[4..];
                Ok(vec![group(out, "Sounds", short.into(), &format!("devil/sounds/{short}"), sounds(d, &d[head..])?)?])
            }),
        ));
    }
    // the textures of rooms and characters are in their models
    let models = |n: &str| {
        ["obj_", "gym_", "snd_", "nut_ext_", "nut_blu_", "nut_lab_", "nut_egy_", "nut_chr_"]
            .iter()
            .any(|p| n.starts_with(p))
    };
    let loose = files.iter().filter(|(n, _)| !n.ends_with(".pak") && !n.ends_with(".nps"));
    for (name, d) in all.iter().chain(loose).filter(|(n, _)| !models(n)) {
        jobs.push((
            name.clone(),
            Box::new(move || {
                let mut pics = Vec::new();
                for (k, (_, p)) in tim2::scan(d).iter().enumerate() {
                    let file = format!("devil/pictures/{}_{k:02}.png", name.replace('/', "_"));
                    out.write(&file, &tim2::png(p)?)?;
                    pics.push(json!({"file": file, "width": p.width, "height": p.height}));
                }
                let info = json!({"kind": "Pictures", "name": name, "files": pics});
                Ok(Vec::from_iter((!pics.is_empty()).then_some(info)))
            }),
        ));
    }
    let done: Vec<_> = jobs.into_par_iter().map(|(name, job)| (name, job())).collect();
    let mut records = Vec::new();
    for (name, r) in done {
        match r {
            Ok(r) => records.extend(r),
            Err(e) => eprintln!("devil {name}: FAILED {e:#}"),
        }
    }
    println!("devil: {}", records.len());
    Ok(records)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn put(d: &mut [u8], at: usize, words: &[u32]) {
        for (i, w) in words.iter().enumerate() {
            d[at + 4 * i..at + 4 * i + 4].copy_from_slice(&w.to_le_bytes());
        }
    }

    #[test]
    fn a_pak_gives_its_files_by_name() {
        let mut d = vec![0u8; 0x184];
        put(&mut d, 0, &[u32::from_le_bytes(*b"BDPK"), 2]);
        put(&mut d, 0x80, &[0x4442, 7, 3, 0, 0x180]);
        d[0x94..0x97].copy_from_slice(b"abc");
        d[0x180..0x183].copy_from_slice(b"xyz");
        let f = unpak(&d).unwrap();
        assert_eq!(f.into_iter().collect::<Vec<_>>(), [("abc".to_string(), &b"xyz"[..])]);
        put(&mut d, 0x90, &[0x182]);
        assert!(unpak(&d).is_err());
    }

    #[test]
    fn a_motion_of_every_other_frame() {
        // two tracks (a place and a turn), 3 frames as 2 keys of 20 bytes
        let mut d = vec![0u8; 0x48 + 32 + 40];
        put(&mut d, 0, &[2 << 16, 20 << 16 | 3, 0, 0x2000_0000]);
        put(&mut d, 0x20, &[0x48, 0, 0x68]);
        put(&mut d, 0x48, &[0xffff, 0xb, 0, 0, 0, 1 << 16 | 7, 12, 0]);
        put(&mut d, 0x68 + 20, &[1f32.to_bits(), 2f32.to_bits(), 3f32.to_bits(), 0x4000]);
        let m = Motion::parse(&d).unwrap();
        assert_eq!((m.keys, m.fps, m.tracks[1].parent), (2, 30.0, Some(0)));
        assert_eq!(m.track(0), [[0.0; 3], [1.0, 2.0, 3.0]]);
        assert!((m.track(1)[1][0] - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
        assert!(Motion::parse(&d[..d.len() - 1]).is_err());
    }

    #[test]
    fn a_sized_bone_turns_back() {
        let b = Bone { parent: None, t: [1.0, 2.0, 3.0], r: [0.3, 0.2, 0.1], size: [2.0, 3.0, 0.5], turn: None };
        let m = crate::skeleton::world(&[b])[0];
        let one = crate::math::mul(&m, &crate::math::inv(&m));
        assert!((0..16).all(|i| (one[i] - if i % 5 == 0 { 1.0 } else { 0.0 }).abs() < 1e-5));
    }
}
