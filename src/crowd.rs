//! The people and animals that watch in an arena. In the arena's file: section 10 their meshes (a full one and a simpler
//! one for far away in turn), 11 the material files, 12 the skeletons, 13 where they stand ("POS", see arena.rs; the slot is
//! their part, then u32 kind and u32 mesh). Kinds: 0 human, 2 penguin, 3 reindeer, 4 seal, 5 a flock on one bone.
//! What they do: a part's tens choose a section of files 1110 + 4 * n (moves) and 1111 + 4 * n (motion banks).
//! Moves: from +0x180 (u32 offset, u32 count) pairs, offsets from +0x26c: 1 conditions (u16 what, u16 value), 5 cancels
//! (24 bytes: u16 command, +4 u16 first condition, +8 u16 next move; command 0x8000 ends a move's list), 11 moves (0x4c
//! bytes: +8 u32 motion, +0x14 u32 first cancel). Everybody starts in move 1 and leaves it at once.
//! shortcut: everybody repeats that first motion, the chains and chances after it are not followed; add them as longer
//! clips if the crowd looks too even.
use crate::archive::{Disc, sections, u32_at};
use crate::glb::Glb;
use crate::math::quat;
use crate::motion::{self, Bank};
use crate::{skeleton, tim2};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::collections::HashMap;

const FPS: f32 = 60.0;

/// Adds everybody of arena `n`, each with a clip of their own. Returns their nodes.
pub fn add(disc: &Disc, n: u32, s: &[&[u8]], pics: &HashMap<u32, tim2::Picture>, g: &mut Glb) -> Result<Vec<usize>> {
    if s[13].len() < 0x50 {
        return Ok(Vec::new()); // an empty section
    }
    let (count, first) = (u32_at(s[13], 0x48)? as usize, u32_at(s[13], 0x4c)? as usize);
    if count == 0 {
        return Ok(Vec::new());
    }
    let (meshes, mifs, skeletons) = (sections(s[10])?, sections(s[11])?, sections(s[12])?);
    let (moves, banks) =
        (disc.read(1110 + 4 * n)?.context("no crowd moves")?, disc.read(1111 + 4 * n)?.context("no crowd motions")?);
    let (moves, banks) = (sections(&moves)?, sections(&banks)?);
    let mut built: HashMap<usize, Vec<(String, usize)>> = HashMap::new();
    let mut clips: HashMap<(usize, usize, usize), (usize, Value)> = HashMap::new();
    let mut out = Vec::new();
    for i in 0..count {
        let at = first + i * 0x70;
        let word = |o: usize| u32_at(s[13], at + o).map(|v| v as usize);
        let m = (0..16).map(|k| u32_at(s[13], at + 4 * k).map(f32::from_bits)).collect::<Result<Vec<_>>>()?;
        if crate::arena::placeless(&m) {
            continue;
        }
        let (part, kind, slot) = (word(0x64)?, word(0x68)? as u32, word(0x6c)?);
        let size = |slot: usize| meshes.get(slot).map_or(0, |m| m.len());
        // the full mesh; a few are only a dummy next to the one that is used
        let slot = if kind == 5 || size(slot) > size(slot ^ 1) { slot } else { slot ^ 1 };
        if size(slot) == 0 {
            continue;
        }
        if let std::collections::hash_map::Entry::Vacant(e) = built.entry(slot) {
            let mut parts = Vec::new();
            for (name, polys) in &crate::arena::objects(meshes[slot], mifs[slot])? {
                if let Some(m) = g.mesh(name, &polys.iter().collect::<Vec<_>>(), pics, true)?.0 {
                    parts.push((name.clone(), m));
                }
            }
            e.insert(parts);
        }
        let bones = skeleton::parse(skeletons[slot])?;
        let (mut kids, skin, bone) = g.joints(&bones);
        for (name, mesh) in &built[&slot] {
            kids.push(g.node(json!({"name": name, "mesh": mesh, "skin": skin})));
        }
        let name = format!("person_{i:02}");
        out.push(g.node(json!({"name": name, "matrix": m, "children": kids})));

        let bank = if part / 10 < moves.len() { part / 10 } else { 0 };
        let motion = start(moves[bank], part as u16, i)?;
        if let Some((old, clip)) = clips.get(&(bank, motion, slot)) {
            // the same keys on this one's bones
            let mut clip = clip.clone();
            clip["name"] = json!(name);
            for c in clip["channels"].as_array_mut().context("a clip has channels")? {
                c["target"]["node"] =
                    json!(c["target"]["node"].as_u64().context("a channel has a node")? as usize - old + bone);
            }
            g.animations.push(clip);
            continue;
        }
        let data = sections(banks[bank])?;
        let b = Bank::parse(data[0])?;
        let mut frames = b.decode(*b.offsets.get(motion).context("the crowd's motion is not in its bank")?)?;
        if kind != 5 {
            // who walks does so on the spot, not to jump back at the end
            let last = frames.len().max(2) - 1;
            let gone = [0, 2].map(|c| (0..2).map(|t| frames[frames.len() - 1][t][c] - frames[0][t][c]).sum::<f32>());
            for (k, f) in frames.iter_mut().enumerate() {
                f[0][0] -= gone[0] * k as f32 / last as f32;
                f[0][2] -= gone[1] * k as f32 / last as f32;
            }
        }
        let scale = skeleton::scale(skeletons[slot])?;
        let poses: Vec<_> = frames.iter().map(|f| motion::crowd_pose(f, kind, bones.len(), scale)).collect();
        let turns: Vec<_> =
            (0..poses[0].1.len()).map(|k| (bone + k, poses.iter().map(|p| quat(p.1[k].1)).collect())).collect();
        g.clip(&name, frames.len(), FPS, &[(bone, poses.iter().map(|p| p.0).collect())], &turns, &[]);
        clips.insert((bank, motion, slot), (bone, g.animations[g.animations.len() - 1].clone()));
    }
    Ok(out)
}

/// The motion that somebody starts with: move 1 goes on to the first cancel whose conditions hold.
/// Conditions: 0x9a the part, 0xe2 and 0xdf a variant (of four, of two), 0xe8 a chance, 0x808d no condition but an effect,
/// 0x141 the end. The game rolls dice for the chances and variants; here the person's number decides.
fn start(d: &[u8], part: u16, who: usize) -> Result<usize> {
    let half = |o: usize| u32_at(d, o & !3).map(|v| (v >> ((o & 2) * 8)) as u16);
    let table = |k: usize| Ok::<_, anyhow::Error>(0x26c + u32_at(d, 0x180 + 8 * k)? as usize);
    let (conditions, cancels, moves) = (table(1)?, table(5)?, table(11)?);
    let mut chance = who % 12;
    let mut at = cancels + 24 * u32_at(d, moves + 0x4c + 0x14)? as usize;
    loop {
        let last = half(at)? == 0x8000;
        let mut holds = true;
        let mut c = conditions + 4 * half(at + 4)? as usize;
        while !last && holds && half(c)? != 0x141 {
            let value = half(c + 2)?;
            holds = match half(c)? {
                0 | 0x808d => true,
                0x9a => value == part,
                0xe2 => value as usize == who % 4,
                0xdf => value as usize == who % 2,
                0xe8 => {
                    chance = chance.wrapping_sub(1);
                    chance == usize::MAX
                }
                _ => false,
            };
            c += 4;
        }
        if last || holds {
            return Ok(u32_at(d, moves + 0x4c * half(at + 8)? as usize + 8)? as usize & 0x3fff);
        }
        at += 24;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    #[test]
    fn a_part_starts_its_own_motion() {
        let mut d = vec![0u8; 0x26c + 0x200];
        let mut put = |o: usize, v: &[u16]| {
            v.iter().enumerate().for_each(|(i, x)| d[o + 2 * i..o + 2 * i + 2].copy_from_slice(&x.to_le_bytes()))
        };
        for (k, at) in [(1, 0u16), (5, 0x20), (11, 0x80)] {
            put(0x180 + 8 * k, &[at, 0]);
        }
        put(0x26c, &[0x9a, 20, 0x141, 0, 0x9a, 21, 0xe8, 100, 0x141, 0]);
        put(0x26c + 0x20, &[0, 0, 0, 0, 2]); // part 20: move 2
        put(0x26c + 0x38, &[0, 0, 2, 0, 3]); // part 21, by chance: move 3
        put(0x26c + 0x50, &[0x8000, 0, 0, 0, 1]); // else move 1
        for m in 1..4 {
            put(0x26c + 0x80 + 0x4c * m + 8, &[0x4000 | (10 * m as u16)]);
        }
        let motion = |part, who| super::start(&d, part, who).unwrap();
        assert_eq!([motion(20, 5), motion(21, 0), motion(21, 1), motion(22, 0)], [20, 30, 10, 10]);
    }
}
