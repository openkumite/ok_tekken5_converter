//! Fighters. Each costume owns 11 files from 230 + 11 * n: 1 and 3 its motion banks (shared by the fighter's costumes) and
//! 10 the model, whose sections are 1 textures (TIM2), 2 the mesh, 3 its skeleton, 4 the material file, 5 a simple mesh
//! (the shadow's), 8 the settings of the helper bones, 13 those of the hair and cloth. Roger Jr. has a second mesh in 9: one triangle, a dummy.
use crate::archive::{Disc, sections};
use crate::cloth::Cloth;
use crate::glb::Glb;
use crate::motion::{self, Bank};
use crate::nud::Polygon;
use crate::skeleton::Bone;
use crate::{helpers, mif, nud, skeleton, tim2};
use anyhow::{Context, Result};
use ok_converter_common::io::Vfs;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub const COSTUMES: u32 = 80;
/// The fighters, in the order of their sound banks, with their costumes.
pub const FIGHTERS: [(&str, std::ops::Range<u32>); 33] = [
    ("Paul Phoenix", 0..2),
    ("Marshall Law", 2..5),
    ("Lei Wulong", 5..7),
    ("King", 7..9),
    ("Yoshimitsu", 9..12),
    ("Nina Williams", 12..14),
    ("Hwoarang", 14..16),
    ("Ling Xiaoyu", 16..21),
    ("Christie Monteiro", 21..23),
    ("Eddy Gordo", 23..25),
    ("Jin Kazama", 25..28),
    ("Julia Chang", 28..30),
    ("Kuma", 30..31),
    ("Panda", 31..32),
    ("Bryan Fury", 32..34),
    ("Heihachi Mishima", 34..36),
    ("Kazuya Mishima", 36..38),
    ("Lee Chaolan", 38..41),
    ("Steve Fox", 41..43),
    ("Craig Marduk", 43..45),
    ("Mokujin", 45..47),
    ("Jack-5", 47..49),
    ("Roger Jr.", 49..51),
    ("Anna Williams", 51..54),
    ("Wang Jinrei", 54..56),
    ("Ganryu", 56..59),
    ("Asuka Kazama", 59..63),
    ("Bruce Irvin", 63..66),
    ("Baek Doo San", 66..68),
    ("Devil Jin", 68..70),
    ("Raven", 70..73),
    ("Feng Wei", 73..75),
    ("Jinpachi Mishima", 75..79),
];
const FPS: f32 = 60.0;

/// Each fighter's portrait: a file of textures. Jinpachi has none.
const PORTRAITS: [u32; 32] = [
    187, 189, 190, 191, 193, 194, 195, 196, 197, 212, 198, 199, 200, 201, 202, 204, 206, 208, 209, 210, 211, 214, 215,
    216, 217, 219, 220, 221, 222, 224, 226, 228,
];

/// Writes OUT/characters/NN.glb and OUT/items/NN_<item>.glb. Returns their manifest records.
pub fn export(disc: &Disc, n: u32, out: &dyn Vfs) -> Result<(Value, Vec<Value>)> {
    let id = 230 + 11 * n;
    let d = disc.read(id + 10)?.context("no such file")?;
    let s = sections(&d)?;
    let pics = tim2::scan(s[1]).into_iter().filter_map(|(_, p)| Some((p.id?, p))).collect();
    let name = format!("{n:02}");
    let mut g = Glb::default();
    let mut item_info = Vec::new();
    let (mut clips, mut stance) = (Vec::new(), None);
    let polys = nud::parse(s[2])?;
    let bones = skeleton::parse(s[3])?;
    let hung = helpers::rehang(&bones);
    let (names, groups) = mif::parse(s[4])?;
    let items: Vec<_> = groups.iter().filter_map(|x| Some((x.name.strip_prefix("DRAW_ITEM_")?, &x.objects))).collect();
    let worn: BTreeSet<usize> = items.iter().flat_map(|x| x.1.iter().copied()).collect();
    let (_, skin, first) = g.skeleton(&hung);
    add_objects(&mut g, &polys, &pics, &names, skin, |o| !worn.contains(&o))?;
    if bones.len() >= 85 {
        let d = disc.read(id + 1)?.context("no motion bank")?;
        g.turn_joints(first, &motion::hands(sections(&d)?.get(1).context("no hand bank")?)?);
    }
    let cloth = Cloth::parse(s[13], &mif::joints(s[4])?, &hung)?;
    for (part, file) in [("a", id + 1), ("b", id + 3)] {
        let (more, stands) = add_motions(
            disc,
            file,
            part,
            &mut g,
            first,
            &bones,
            skeleton::scale(s[3])?,
            &helpers::params(s[8])?,
            &hung,
            &cloth,
        )?;
        clips.extend(more);
        stance = stance.or(stands);
    }
    for (item, objects) in items {
        let mut g = Glb::default();
        let (_, skin, _) = g.skeleton(&hung);
        if add_objects(&mut g, &polys, &pics, &names, skin, |o| objects.contains(&o))? == 0 {
            continue;
        }
        let file = format!("items/{name}_{item}.glb");
        out.write(&file, &g.finish()?)?;
        let parts: Vec<_> = objects.iter().map(|&o| &names[o]).collect();
        // DRAW_CHAR_<item>_<item>..: what these items hide
        let hides: Vec<_> = groups
            .iter()
            .filter(|x| x.name.strip_prefix("DRAW_CHAR_").is_some_and(|c| c.split('_').any(|c| c == item)))
            .flat_map(|x| x.objects.iter().map(|&o| &names[o]))
            .collect();
        item_info.push(json!({"file": file, "code": item, "costume": n, "parts": parts, "hides": hides}));
    }
    let file = format!("characters/{name}.glb");
    out.write(&file, &g.finish()?)?;
    let mut info = json!({"file": file, "name": "Placeholder", "costume": n, "clips": clips, "stance": stance});
    if let Some(i) = FIGHTERS.iter().position(|f| f.1.contains(&n)) {
        info["name"] = json!(format!("{} {}", FIGHTERS[i].0, n - FIGHTERS[i].1.start + 1));
        info["portrait"] = json!(PORTRAITS.get(i).map(|p| format!("textures/{p:04}_00.png")));
    }
    Ok((info, item_info))
}

/// One skinned node per wanted object. Returns how many.
fn add_objects(
    g: &mut Glb,
    polys: &[Polygon],
    pics: &std::collections::HashMap<u32, tim2::Picture>,
    names: &[String],
    skin: usize,
    want: impl Fn(usize) -> bool,
) -> Result<usize> {
    let mut n = 0;
    for (o, name) in names.iter().enumerate().filter(|(o, _)| want(*o)) {
        let own: Vec<&Polygon> = polys.iter().filter(|p| p.object == o).collect();
        let (mesh, missing) = g.mesh(name, &own, pics, false)?;
        if missing > 0 {
            eprintln!("warning: {name}: {missing} polygons have no texture and are left out");
        }
        if let Some(mesh) = mesh {
            let node = g.node(json!({"name": name, "mesh": mesh, "skin": skin}));
            g.roots.push(node);
            n += 1;
        }
    }
    Ok(n)
}

/// Every distinct motion of a bank as a clip on the skeleton's nodes. Returns (name, frames) of each, and the name of the
/// fighting stance: in every bank it is the next motion after the 85 frames
/// of guard that ends as it began, on the spot, upright and without a blow.
#[allow(clippy::too_many_arguments)]
fn add_motions(
    disc: &Disc,
    file: u32,
    part: &str,
    g: &mut Glb,
    first: usize,
    bones: &[Bone],
    scale: f32,
    params: &[f32; 5],
    hung: &[Bone],
    cloth: &Cloth,
) -> Result<(Vec<Value>, Option<String>)> {
    let d = disc.read(file)?.context("no motion bank")?;
    let bank = Bank::parse(sections(&d)?[0])?;
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let (mut guard, mut stance) = (None, None);
    for (slot, &o) in bank.offsets.iter().enumerate() {
        if !seen.insert(o) {
            continue;
        }
        let frames = bank.decode(o).with_context(|| format!("motion {slot} of file {file}"))?;
        let mut places = Vec::with_capacity(frames.len());
        let mut poses = Vec::with_capacity(frames.len());
        let mut turns: Vec<(usize, Vec<[f32; 4]>)> = Vec::new();
        for f in &frames {
            let (place, mut pose) = motion::pose(f, scale);
            pose.retain(|(b, _)| *b < bones.len());
            pose.extend(helpers::turns_for(bones, &pose, params));
            places.push(place);
            for (k, &(bone, r)) in pose.iter().enumerate() {
                if turns.len() == k {
                    turns.push((first + bone, Vec::with_capacity(frames.len())));
                }
                turns[k].1.push(crate::math::quat(r));
            }
            poses.push(pose);
        }
        let name = format!("{part}_{slot:04}");
        // how far the end is from the start: the least dot product of a bone's turns, and the hips in millimetres
        let (p, q) = (places[0], places[places.len() - 1]);
        let same = turns
            .iter()
            .map(|(_, t)| t[0].iter().zip(t[t.len() - 1]).map(|(a, b)| a * b).sum::<f32>().abs())
            .fold(1.0, f32::min);
        // and no blow: no bone turns 50 degrees in a frame
        let calm = turns
            .iter()
            .all(|(_, t)| t.windows(2).all(|w| (0..4).map(|k| w[0][k] * w[1][k]).sum::<f32>().abs() > 0.906));
        let drift = (0..3).map(|k| (p[k] - q[k]).abs()).fold(0.0, f32::max);
        match guard {
            None if frames.len() == 85 && same > 0.9999 => guard = Some(p[1]),
            Some(height)
                if stance.is_none()
                    && calm
                    && frames.len() >= 30
                    && same > 0.995
                    && drift < 25.0
                    && p[1] > height * 0.78 =>
            {
                stance = Some(name.clone())
            }
            _ => {}
        }
        let swung = cloth.swing(hung, &places, &poses, same > 0.995 && drift < 25.0);
        turns.extend(swung.into_iter().map(|(b, t)| (first + b, t.into_iter().map(crate::math::quat).collect())));
        g.clip(&name, frames.len(), FPS, &[(first, places)], &turns, &[]);
        out.push(json!([name, frames.len()]));
    }
    Ok((out, stance))
}
