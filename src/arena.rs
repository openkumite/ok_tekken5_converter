//! Arenas. Files 1113 + 4 * n: section 1 textures, 2 layers of fixed meshes (sky, far, ground...; the sixth is only
//! the grey sheet the fighters' shadows are drawn on) with their material files in 3, 4 the loose objects (30 slots) with
//! material files in 5, 6 where the loose objects stand ("POS"). 10 to 13 are the crowd, see crowd.rs.
//! POS: +0x50 record count, +0x54 first record (+0x48 and +0x4c for the crowd); a record is f32 matrix[16], angles[4],
//! scale[4], u32 id, u32 object slot, 8 bytes.
//! 19 are the motions of the scenery, a section a layer, see `motions`.
//! Object names tell how the game draws them: O_MATRIX objects stand where their material file says, and may move by a motion
//! of section 19, face the camera, or bend in the wind (sway.rs). Textures may be films (glb.rs, `film`). The loose objects that have no place (debris of what breaks) go to a second file, all at the origin.
use crate::archive::{Disc, sections, u32_at};
use crate::glb::{Glb, SCALE};
use crate::math::{M4, euler_zyx, inv_rigid, mul, quat};
use crate::nud::Polygon;
use crate::{crowd, flakes, mif, nud, sway, tim2};
use anyhow::{Context, Result};
use ok_converter_common::io::Vfs;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub const ARENAS: u32 = 18;
/// The game's own names, drawn in the pictures of file 1235.
pub const NAMES: [&str; ARENAS as usize] = [
    "Dragon's Nest",
    "Burning Temple",
    "Waterfall",
    "Urban Jungle",
    "City at Sunset",
    "Moonlit Wilderness",
    "Pirate's Cove",
    "Secret Garden",
    "Cathedral",
    "Acid Rain",
    "Polar Paradise",
    "Hell's Gate",
    "The Final Frontier",
    "Poolside",
    "Final Stage",
    "Final Stage 2",
    "Final Stage 3",
    "Empty",
];

type Pictures = HashMap<u32, tim2::Picture>;

/// Writes OUT/arenas/NN.glb and, when the arena has parts without a place, OUT/arenas/NN_parts.glb.
pub fn export(disc: &Disc, n: u32, out: &dyn Vfs) -> Result<Value> {
    let d = disc.read(1113 + 4 * n)?.context("no such file")?;
    let s = sections(&d)?;
    let pics: Pictures = tim2::scan(s[1]).into_iter().filter_map(|(_, p)| Some((p.id?, p))).collect();
    let (mut g, mut parts) = (Glb::default(), Glb::default());
    let (mut top, mut loose) = (Vec::new(), Vec::new());
    let moved = sections(s[19])?;
    for (layer, (mesh, names)) in sections(s[2])?.into_iter().zip(sections(s[3])?).enumerate().take(5) {
        let objects = objects(mesh, names)?;
        if objects.is_empty() {
            continue;
        }
        let (places, moves) = (mif::places(names)?, motions(moved[layer])?);
        // a node each for the objects that have a place, as others hang on them
        let nodes: Vec<_> =
            objects.iter().map(|(name, _)| name.contains("MATRIX").then(|| g.node(json!({"name": name})))).collect();
        let ways = mif::ways(names)?;
        let mut kids = Vec::new();
        let mut hung: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut plants = Vec::new();
        for (i, (name, polys)) in objects.iter().enumerate() {
            let Some(node) = nodes[i] else {
                kids.extend(add(&mut g, name, polys, &pics)?);
                continue;
            };
            // the flowers' flat stand-in for far away
            if !(n == 5 && name.contains("O_ODISTU")) {
                let own = add(&mut g, name, polys, &pics)?;
                if ways[i].0 & mif::SWAY != 0 {
                    let turns = sway::turns(&places[i].1);
                    plants.extend(own.iter().map(|&k| (k, turns.clone())));
                }
                if !own.is_empty() {
                    hung.entry(i).or_default().extend(own);
                }
            }
            if ways[i].0 & mif::AIM != 0 {
                g.nodes[node]["extras"] = json!({"aim": true});
            }
            let parent = places[i].0.filter(|&p| nodes[p].is_some());
            if let Some(m) = moves.get(&i) {
                g.nodes[node]["translation"] = json!(m.places[0]);
                g.nodes[node]["rotation"] = json!(m.turns[0]);
                if m.fade.iter().any(|&f| f != 1.0) {
                    g.nodes[node]["extras"] = json!({"fade": m.fade, "fps": FPS});
                }
                g.clip(
                    &format!("scenery_{layer}_{i:03}"),
                    m.places.len(),
                    FPS,
                    &[(node, m.places.clone())],
                    &[(node, m.turns.clone())],
                    &[],
                );
            } else {
                let m: M4 = parent.map_or(places[i].1, |p| mul(&inv_rigid(&places[p].1), &places[i].1));
                g.nodes[node]["matrix"] = json!(m);
            }
            match parent {
                Some(p) => hung.entry(p).or_default().push(node),
                None => kids.push(node),
            }
        }
        for (p, children) in hung {
            if let Some(node) = nodes[p] {
                g.nodes[node]["children"] = json!(children);
            }
        }
        if let Some((_, turns)) = plants.first() {
            g.clip("wind", turns.len(), sway::FPS, &[], &plants, &[]);
        }
        if !kids.is_empty() {
            top.push(g.node(json!({"name": format!("layer_{layer}"), "children": kids})));
        }
    }
    let (count, first) = (u32_at(s[6], 0x50)? as usize, u32_at(s[6], 0x54)? as usize);
    let (meshes, mifs) = (sections(s[4])?, sections(s[5])?);
    let mut built = HashSet::new();
    let mut props = 0;
    for i in 0..count {
        let at = first + i * 0x70;
        let slot = u32_at(s[6], at + 0x64)? as usize;
        let m = (0..16).map(|k| u32_at(s[6], at + 4 * k).map(f32::from_bits)).collect::<Result<Vec<_>>>()?;
        if placeless(&m) {
            continue;
        }
        let Some(mesh) = meshes.get(slot) else { continue };
        let mut kids = Vec::new();
        for (name, polys) in &objects(mesh, mifs[slot])? {
            kids.extend(add(&mut g, name, polys, &pics)?);
        }
        built.insert(slot);
        if !kids.is_empty() {
            top.push(g.node(json!({"name": format!("prop_{i:02}"), "matrix": m, "children": kids})));
            props += 1;
        }
    }
    top.extend(flakes::add_to(&mut g, n, &pics)?);
    let people = crowd::add(disc, n, &s, &pics, &mut g)?;
    let crowd = people.len();
    if crowd > 0 {
        top.push(g.node(json!({"name": "crowd", "children": people})));
    }
    for (slot, mesh) in meshes.iter().enumerate().filter(|(slot, _)| !built.contains(slot)) {
        for (name, polys) in &objects(mesh, mifs[slot])? {
            let name = format!("object_{slot:02}{name}");
            let own = add(&mut parts, &name, polys, &pics)?;
            // the frames of a film are one thing
            loose.extend(if own.len() > 1 { vec![parts.node(json!({"name": name, "children": own}))] } else { own });
        }
    }
    let file = format!("arenas/{n:02}.glb");
    write(g, top, out, &file)?;
    let mut info = json!({"file": file, "name": NAMES[n as usize], "props": props, "crowd": crowd});
    if !loose.is_empty() {
        let file = format!("arenas/{n:02}_parts.glb");
        info["loose"] = json!(loose.len());
        write(parts, loose, out, &file)?;
        info["parts"] = json!(file);
    }
    Ok(info)
}

/// In the middle of the ring, or in a row beside it, lie things that the game puts in place later, like debris.
pub fn placeless(m: &[f32]) -> bool {
    m[12].hypot(m[14]) < 500.0 || m[13..15].iter().all(|x| x.abs() < 1.0)
}

/// Keys a second of the scenery's motions. shortcut: guessed from their lengths (61, 121, 301, 1201 keys), read it from the
/// game's code if something moves at a wrong speed.
const FPS: f32 = 30.0;

struct Motion {
    places: Vec<[f32; 3]>,
    turns: Vec<[f32; 4]>,
    /// How opaque it is, at most a little over 1.
    fade: Vec<f32>,
}

/// The motions of a layer's objects, by object number. Each is a section: u32 object, f32 scale[3], u16 kind (1 repeats,
/// 2 goes on turning from where it ended), then from +0x158 u32 size, +0x178 u32 key count, and from +0x184 the keys:
/// 9 x f32, the place in millimetres, the turns about x, y, z in 16-bit angles, the opacity in thousandths, 0, 0.
fn motions(d: &[u8]) -> Result<HashMap<usize, Motion>> {
    let mut out = HashMap::new();
    if u32_at(d, 0)? == 0 {
        return Ok(out);
    }
    for c in sections(d)? {
        let count = u32_at(c, 0x178)? as usize;
        let keys = (0..count)
            .map(|k| (0..7).map(|i| u32_at(c, 0x184 + 36 * k + 4 * i).map(f32::from_bits)).collect::<Result<Vec<_>>>())
            .collect::<Result<Vec<_>>>()?;
        let (first, last) = (keys.first().context("a motion without keys")?, &keys[count - 1]);
        // the turn of one round, and how many rounds bring it back to the start
        let on = [3, 4, 5].map(|i| {
            if u32_at(c, 0x10).is_ok_and(|k| k & 0xff == 2) { (last[i] - first[i]) as i32 as i16 as f32 } else { 0.0 }
        });
        let most = on.iter().fold(0.0f32, |a, x| a.max(x.abs()));
        // (0.1 degree off is a whole turn: a wheel of Dragon's Nest ends one 65536th off, which would take 65536 rounds)
        let rounds = if most > 18.0 { (65536.0 / most).round() as usize } else { 1 };
        let mut m =
            Motion { places: Vec::new(), turns: Vec::new(), fade: keys.iter().map(|k| k[6] / 1000.0).collect() };
        for f in 0..rounds * (count - 1).max(1) + 1 {
            let (round, k) = if count > 1 { ((f / (count - 1)).min(rounds - 1), f) } else { (0, 0) };
            let k = &keys[k - round * (count - 1)];
            m.places.push([k[0], k[1], k[2]]);
            m.turns.push(quat(euler_zyx(
                [0, 1, 2].map(|i| (k[3 + i] + on[i] * round as f32) * std::f32::consts::TAU / 65536.0),
            )));
        }
        out.insert(u32_at(c, 0)? as usize, m);
    }
    Ok(out)
}

pub fn write(mut g: Glb, top: Vec<usize>, out: &dyn Vfs, file: &str) -> Result<()> {
    let root = g.node(json!({"name": "arena", "scale": [SCALE, SCALE, SCALE], "children": top}));
    g.roots.push(root);
    out.write(file, &g.finish()?)
}

/// The mesh's objects with their names.
pub fn objects(mesh: &[u8], names: &[u8]) -> Result<Vec<(String, Vec<Polygon>)>> {
    if mesh.is_empty() {
        return Ok(Vec::new());
    }
    let mut out: Vec<_> = mif::parse(names)?.0.into_iter().map(|n| (n, Vec::new())).collect();
    let ways = mif::ways(names)?;
    for mut p in nud::parse(mesh)? {
        if p.texture >> 16 == 1 {
            p.flip = ways.get(p.object).context("object without a record")?.1;
        }
        out.get_mut(p.object).context("object without a name")?.1.push(p);
    }
    Ok(out)
}

/// The nodes of an object: one for its mesh, and those of its films.
fn add(g: &mut Glb, name: &str, polys: &[Polygon], pics: &Pictures) -> Result<Vec<usize>> {
    let (films, still): (Vec<_>, Vec<_>) = polys.iter().partition(|p| p.flip[0] > 1);
    let mesh = g.mesh(name, &still, pics, true)?.0;
    let mut nodes: Vec<usize> = mesh.map(|m| g.node(json!({"name": name, "mesh": m}))).into_iter().collect();
    for p in films {
        nodes.extend(g.film(name, p, pics)?);
    }
    Ok(nodes)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_wheel_turns_on() {
        // one section: two keys, a quarter turn about x a round
        let mut d = vec![0u8; 16 + 0x184 + 72];
        let mut put = |o: usize, v: u32| d[o..o + 4].copy_from_slice(&v.to_le_bytes());
        for (o, v) in [(0, 1), (4, 16), (8, 0x184 + 72), (16, 7), (16 + 0x10, 2), (16 + 0x178, 2)] {
            put(o, v);
        }
        for (key, x) in [(0, 0.0f32), (1, 16384.0)] {
            put(16 + 0x184 + 36 * key, 5.0f32.to_bits());
            put(16 + 0x184 + 36 * key + 12, x.to_bits());
            put(16 + 0x184 + 36 * key + 24, 1000.0f32.to_bits());
        }
        let m = &motions(&d).unwrap()[&7];
        assert_eq!((m.places.len(), m.places[4], &m.fade[..]), (5, [5.0, 0.0, 0.0], &[1.0, 1.0][..]));
        assert!((m.turns[2][0].abs() - 1.0).abs() < 1e-3); // half a turn in the middle
        // a round that is as good as whole is one
        d[16 + 0x184 + 36 + 12..][..4].copy_from_slice(&65535.0f32.to_bits().to_le_bytes());
        assert_eq!(motions(&d).unwrap()[&7].places.len(), 2);
    }
}
