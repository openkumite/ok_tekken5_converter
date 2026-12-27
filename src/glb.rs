//! Writes glTF 2.0 binary files.
use crate::math::{add, cross, dot, inv, quat, sub};
use crate::nud::{Polygon, Vertex};
use crate::skeleton::{self, Bone};
use crate::tim2::{self, Picture};
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

/// Everything a polygon's material depends on.
type Look = (u32, u64, u8, Option<u32>, bool, bool, [u32; 2], Option<usize>);

#[derive(Default)]
pub struct Glb {
    bin: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
    pub nodes: Vec<Value>,
    meshes: Vec<Value>,
    materials: Vec<Value>,
    textures: Vec<Value>,
    images: Vec<Value>,
    skins: Vec<Value>,
    pub animations: Vec<Value>,
    pub roots: Vec<usize>,
    times: HashMap<(usize, usize), usize>,
    material_of: HashMap<Look, Option<Material>>,
    /// What is written already, so that equal data is stored once.
    seen: HashMap<Vec<u8>, usize>,
    known: HashMap<(usize, u32, usize, String), usize>,
    /// By frames and time a frame: a node and the frame of the film that it shows.
    films: BTreeMap<(usize, usize), Vec<(usize, usize)>>,
}

/// A material and how the mesh's UVs map onto its (possibly cropped) texture: scale, then offset.
#[derive(Clone, Copy)]
struct Material {
    index: usize,
    scale: [f32; 2],
    offset: [f32; 2],
}

/// Millimetres to metres.
pub const SCALE: f32 = 0.001;

/// The frames that keep a key when one in `step` does: always the first and the last. Step 0 keeps one key.
fn keys(frames: usize, step: usize) -> impl Iterator<Item = usize> {
    let last = if step == 0 { 0 } else { frames - 1 };
    (0..last).step_by(step.max(1)).chain([last])
}

/// The widest key spacing from which linear interpolation gives every frame back within `tolerance`.
fn widest<const N: usize>(d: &[[f32; N]], tolerance: f32) -> usize {
    if d.iter().all(|v| (0..N).all(|k| (v[k] - d[0][k]).abs() <= tolerance / 2.0)) {
        return 0;
    }
    [16, 8, 4, 2]
        .into_iter()
        .find(|&step| {
            let k: Vec<usize> = keys(d.len(), step).collect();
            k.windows(2).all(|w| {
                (w[0]..w[1]).all(|f| {
                    let t = (f - w[0]) as f32 / (w[1] - w[0]) as f32;
                    (0..N).all(|c| (d[w[0]][c] * (1.0 - t) + d[w[1]][c] * t - d[f][c]).abs() <= tolerance)
                })
            })
        })
        .unwrap_or(1)
}

/// How long a moving texture takes until it is (as good as) back where it was, and how far it went: whole numbers.
fn round(speed: [f32; 2]) -> (f32, [f32; 2]) {
    let fast = speed.iter().fold(0.0f32, |a, s| a.max(s.abs()));
    let off = |n: usize| {
        speed
            .iter()
            .map(|s| {
                let x = s * n as f32 / fast;
                (x - x.round()).abs()
            })
            .fold(0.0, f32::max)
    };
    let n = (1..=200)
        .find(|&n| off(n) < 0.01)
        .unwrap_or_else(|| (1..=200).min_by(|&a, &b| off(a).total_cmp(&off(b))).unwrap_or(1));
    let time = n as f32 / fast;
    (time, speed.map(|s| (s * time).round()))
}

impl Glb {
    fn view(&mut self, bytes: &[u8]) -> usize {
        if let Some(&v) = self.seen.get(bytes) {
            return v;
        }
        self.bin.resize(self.bin.len().next_multiple_of(4), 0);
        self.views.push(json!({"buffer": 0, "byteOffset": self.bin.len(), "byteLength": bytes.len()}));
        self.bin.extend_from_slice(bytes);
        self.seen.insert(bytes.to_vec(), self.views.len() - 1);
        self.views.len() - 1
    }

    fn accessor(&mut self, bytes: &[u8], component: u32, count: usize, ty: &str) -> usize {
        let v = self.view(bytes);
        *self.known.entry((v, component, count, ty.into())).or_insert_with(|| {
            self.accessors.push(json!({"bufferView": v, "componentType": component, "count": count, "type": ty}));
            self.accessors.len() - 1
        })
    }

    /// Float data, with the bounds glTF wants for positions and times.
    pub fn floats<const N: usize>(&mut self, d: &[[f32; N]]) -> usize {
        let ty = match N {
            1 => "SCALAR",
            2 => "VEC2",
            3 => "VEC3",
            4 => "VEC4",
            _ => "MAT4",
        };
        let bytes: Vec<u8> = d.iter().flatten().flat_map(|x| x.to_le_bytes()).collect();
        let a = self.accessor(&bytes, 5126, d.len(), ty);
        if N == 1 || N == 3 {
            let fold = |f: fn(f32, f32) -> f32| {
                (0..N).map(|k| d.iter().map(|v| v[k]).reduce(f).unwrap_or(0.0)).collect::<Vec<_>>()
            };
            self.accessors[a]["min"] = json!(fold(f32::min));
            self.accessors[a]["max"] = json!(fold(f32::max));
        }
        a
    }

    /// Turns joints away from the bind pose, for every clip that does not move them.
    pub fn turn_joints(&mut self, first: usize, turns: &[(usize, crate::math::M3)]) {
        for (b, r) in turns {
            self.nodes[first + b]["rotation"] = json!(quat(*r));
        }
    }

    /// A clip of `frames` frames. Each track is a (node, one place a frame) a (node, one turn a frame) or a (node, one size a frame).
    pub fn clip(
        &mut self,
        name: &str,
        frames: usize,
        fps: f32,
        places: &[(usize, Vec<[f32; 3]>)],
        turns: &[(usize, Vec<[f32; 4]>)],
        sizes: &[(usize, Vec<[f32; 3]>)],
    ) {
        let (mut samplers, mut channels) = (Vec::new(), Vec::new());
        let mut track = |g: &mut Glb, node: usize, path: &str, step: usize, output: usize| {
            let input = *g.times.get(&(frames, step)).unwrap_or(&usize::MAX);
            let input = if input != usize::MAX {
                input
            } else {
                let a = g.floats(&keys(frames, step).map(|f| [f as f32 / fps]).collect::<Vec<_>>());
                g.times.insert((frames, step), a);
                a
            };
            samplers.push(json!({"input": input, "output": output}));
            channels.push(json!({"sampler": samplers.len() - 1, "target": {"node": node, "path": path}}));
        };
        // to half a millimetre, and a hundredth of the size
        for (path, close, (node, d)) in
            places.iter().map(|d| ("translation", 0.5, d)).chain(sizes.iter().map(|d| ("scale", 0.01, d)))
        {
            let step = widest(d, close);
            let k: Vec<_> = keys(frames, step).map(|f| d[f]).collect();
            let output = self.floats(&k);
            track(self, *node, path, step, output);
        }
        for (node, d) in turns {
            // the shorter way from key to key, as 16-bit integers
            let mut last = [0.0; 4];
            let d: Vec<[f32; 4]> = d
                .iter()
                .map(|q| {
                    let s = if (0..4).map(|k| q[k] * last[k]).sum::<f32>() < 0.0 { -1.0 } else { 1.0 };
                    last = q.map(|x| x * s);
                    last
                })
                .collect();
            let step = widest(&d, 0.001); // 0.1 degree
            let k: Vec<[f32; 4]> = keys(frames, step).map(|f| d[f]).collect();
            let bytes: Vec<u8> =
                k.iter().flatten().flat_map(|x| ((x * 32767.0).round() as i16).to_le_bytes()).collect();
            let output = self.accessor(&bytes, 5122, k.len(), "VEC4");
            self.accessors[output]["normalized"] = json!(true);
            track(self, *node, "rotation", step, output);
        }
        self.animations.push(json!({"name": name, "samplers": samplers, "channels": channels}));
    }

    /// The material of a polygon: texture, wrap mode and blending. `None` when the texture is missing.
    /// `mask` is the material under it, whose alpha says how much of this one shows.
    fn material(
        &mut self,
        p: &Polygon,
        mirror: Option<u32>,
        mask: Option<usize>,
        pics: &HashMap<u32, Picture>,
        unlit: bool,
    ) -> Result<Option<Material>> {
        // ALPHA, as (A - B) * C + D: 0x44 is ordinary blending, 0x48, 0x68 and 0x58 add (by the source's, a fixed and
        // the frame's alpha), 0x89 is Cd * As: it darkens. 0 draws opaque, and so does 9, the colours over a mirror
        let blend = match p.alpha & 0xff {
            0 | 9 | 0x0a => 0,
            0x48 | 0x68 | 0x58 => 2,
            0x89 => 3,
            _ => 1u8,
        };
        let ball = matches!(p.shader >> 16, 0x1001 | 0x1003);
        // see-through by its corners' colours
        let faded = blend == 1 && p.colored && p.strips.iter().flatten().any(|v| v.color[3] < 0x78);
        let key = (p.texture, p.clamp, blend, mirror, ball, faded, p.scroll.map(f32::to_bits), mask);
        if let Some(&m) = self.material_of.get(&key) {
            return Ok(m);
        }
        let Some(pic) = pics.get(&p.texture) else {
            self.material_of.insert(key, None);
            return Ok(None);
        };
        // GS CLAMP: per axis 0 repeat, 1 clamp, 2 clamp to a region [min, max], 3 repeat a region (mask, fixed bits)
        let axis = |mode: u64, a: u64, b: u64, size: usize| -> (usize, usize, u32) {
            let (a, b) = (a as usize, b as usize);
            match mode {
                0 => (0, size, 10497),
                2 if a <= b && b < size => (a, b - a + 1, 33071),
                3 if b + a < size => (b, a + 1, 10497),
                _ => (0, size, 33071),
            }
        };
        let c = p.clamp;
        let (x, w, ws) = axis(c & 3, c >> 4 & 0x3ff, c >> 14 & 0x3ff, pic.width);
        let (y, h, wt) = axis(c >> 2 & 3, c >> 24 & 0x3ff, c >> 34 & 0x3ff, pic.height);
        let mut rgba: Vec<u8> = (y..y + h)
            .flat_map(|r| pic.rgba[(r * pic.width + x) * 4..(r * pic.width + x + w) * 4].iter().copied())
            .collect();
        if blend == 3 {
            // the same as black that covers by what is taken away
            rgba.as_chunks_mut::<4>().0.iter_mut().for_each(|c| *c = [0, 0, 0, 255 - c[3]]);
        }
        // blended surfaces with (almost) no half-transparent texels are cut-outs: they need no sorting
        let half = rgba.as_chunks::<4>().0.iter().filter(|c| (24..232).contains(&c[3])).count();
        let clear = rgba.as_chunks::<4>().0.iter().filter(|c| c[3] < 24).count();
        let mode = match blend {
            0 => "OPAQUE",
            1 if faded => "BLEND",
            1 if half == 0 && clear == 0 => "OPAQUE",
            1 if half * 6 < w * h => "MASK",
            _ => "BLEND",
        };
        let png = tim2::png(&Picture { id: pic.id, width: w, height: h, rgba })?;
        let view = self.view(&png);
        let name = format!("tex_{:08x}", p.texture);
        self.images.push(json!({"bufferView": view, "mimeType": "image/png", "name": name}));
        let sampler = (ws == 33071) as usize + 2 * (wt == 33071) as usize;
        self.textures.push(json!({"source": self.images.len() - 1, "sampler": sampler}));
        let mut m = json!({"name": name, "alphaMode": mode, "doubleSided": true, "pbrMetallicRoughness": {
            "baseColorTexture": {"index": self.textures.len() - 1}, "metallicFactor": 0.0, "roughnessFactor": 0.9}});
        if mode == "MASK" {
            m["alphaCutoff"] = json!(0.4);
        }
        // what core glTF cannot say, for the viewer
        if blend == 2 {
            m["extras"]["blend"] = json!("additive");
        }
        let scale = [pic.width.next_power_of_two() as f32 / w as f32, pic.height.next_power_of_two() as f32 / h as f32];
        if p.scroll != [0.0; 2] {
            m["extras"]["scroll"] = json!([p.scroll[0] * scale[0], p.scroll[1] * scale[1]]);
            m["pbrMetallicRoughness"]["baseColorTexture"]["extensions"] =
                json!({"KHR_texture_transform": {"offset": [0.0, 0.0]}});
        }
        if let Some(under) = mask {
            let under = &self.materials[under];
            m["extras"]["mask"] = under["pbrMetallicRoughness"]["baseColorTexture"]["index"].clone();
            m["extras"]["maskScroll"] = under["extras"]["scroll"].clone();
        }
        if ball {
            m["extras"]["ball"] = json!(true);
            m["extras"]["reflect"] = json!(p.shader >> 16 == 0x1001);
        }
        if let Some(pic) = mirror.and_then(|t| pics.get(&t)) {
            let png = tim2::png(pic)?;
            let view = self.view(&png);
            self.images.push(json!({"bufferView": view, "mimeType": "image/png", "name": "mirror"}));
            self.textures.push(json!({"source": self.images.len() - 1, "sampler": 0}));
            m["extras"]["mirror"] = json!(self.textures.len() - 1);
            m["extras"]["reflect"] = json!(unlit);
        }
        if unlit {
            m["extensions"] = json!({"KHR_materials_unlit": {}});
        }
        self.materials.push(m);
        let r = Material {
            index: self.materials.len() - 1,
            // the GS measures UVs in textures with sides of a power of two: a picture 192 high fills 3/4 of 256
            scale,
            offset: [-(x as f32) / w as f32, -(y as f32) / h as f32],
        };
        self.material_of.insert(key, Some(r));
        Ok(Some(r))
    }

    /// One mesh of these polygons. Polygons whose texture is missing are left out and counted.
    pub fn mesh(
        &mut self,
        name: &str,
        polys: &[&Polygon],
        pics: &HashMap<u32, Picture>,
        unlit: bool,
    ) -> Result<(Option<usize>, usize)> {
        #[derive(Default)]
        struct Part {
            v: Vec<Vertex>,
            idx: Vec<u32>,
            seen: HashMap<[u32; 16], u32>,
            masked: bool,
        }
        let mut parts: Vec<(usize, Part)> = Vec::new();
        let mut missing = 0;
        let (skinned, colored) = (polys.iter().any(|p| p.skinned), polys.iter().any(|p| p.colored));
        for (i, p) in polys.iter().enumerate() {
            // A shiny surface is two passes over the same vertices: a mirror-ball picture, then the real colours as
            // Cs + Cd * As, whose alpha says how much of the mirror stays. In arenas the picture comes second, as
            // Cs * Ad + Cd, which is the same. They become one material.
            let size = |p: &Polygon| p.strips.iter().map(Vec::len).sum::<usize>();
            let shines = |mirror: &Polygon, own: &Polygon, after: bool| {
                let (shader, by) =
                    if after { (0x1001, mirror.alpha & 0xff == 0x58) } else { (0x1003, own.alpha & 0xff == 9) };
                mirror.shader >> 16 == shader && by && mirror.object == own.object && size(mirror) == size(own)
            };
            let (before, next) = (i.checked_sub(1).map(|k| polys[k]), polys.get(i + 1).copied());
            if next.is_some_and(|o| shines(p, o, false)) || before.is_some_and(|o| shines(p, o, true)) {
                continue;
            }
            let mirror =
                before.filter(|o| shines(o, p, false)).or(next.filter(|o| shines(o, p, true))).map(|o| o.texture);
            // Cs * Ad + Cd: a second pass that shows as far as the alpha of the one under it says
            let under = before.filter(|o| {
                p.alpha & 0xff == 0x58 && p.shader >> 16 != 0x1001 && o.object == p.object && size(o) == size(p)
            });
            let mask = match under {
                Some(o) => self.material(o, None, None, pics, unlit)?.map(|m| (o, m)),
                None => None,
            };
            let Some(m) = self.material(p, mirror, mask.map(|(_, m)| m.index), pics, unlit)? else {
                missing += 1;
                continue;
            };
            let at = parts.iter().position(|x| x.0 == m.index).unwrap_or_else(|| {
                parts.push((m.index, Part::default()));
                parts.len() - 1
            });
            let part = &mut parts[at].1;
            part.masked = mask.is_some();
            for (s, strip) in p.strips.iter().enumerate() {
                let ids: Vec<u32> = strip
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let mut v = *v;
                        v.uv2 = [0.0; 2];
                        if let Some((o, m)) = mask
                            && let Some(o) = o.strips.get(s).and_then(|s| s.get(i))
                        {
                            v.uv2 = [0, 1].map(|k| o.uv[k] * m.scale[k] + m.offset[k]);
                            v.color[3] = o.color[3];
                        }
                        v.uv = [0, 1].map(|k| v.uv[k] * m.scale[k] + m.offset[k]);
                        let b = |x: f32| x.to_bits();
                        let key = [
                            b(v.pos[0]),
                            b(v.pos[1]),
                            b(v.pos[2]),
                            b(v.nrm[0]),
                            b(v.nrm[1]),
                            b(v.nrm[2]),
                            b(v.uv[0]),
                            b(v.uv[1]),
                            u32::from_le_bytes(v.color),
                            u32::from_le_bytes(v.bones),
                            b(v.weights[0]),
                            b(v.weights[1]),
                            b(v.weights[2]),
                            b(v.weights[3]),
                            b(v.uv2[0]),
                            b(v.uv2[1]),
                        ];
                        *part.seen.entry(key).or_insert_with(|| {
                            part.v.push(v);
                            part.v.len() as u32 - 1
                        })
                    })
                    .collect();
                for (t, last) in ids.windows(3).zip(&strip[2.min(strip.len())..]) {
                    if last.no_draw || t[0] == t[1] || t[1] == t[2] || t[0] == t[2] {
                        continue;
                    }
                    // strips do not keep one facing: turn each triangle to its normals
                    let v = [t[0], t[1], t[2]].map(|i| part.v[i as usize]);
                    let face = cross(sub(v[1].pos, v[0].pos), sub(v[2].pos, v[0].pos));
                    let away = dot(face, add(add(v[0].nrm, v[1].nrm), v[2].nrm)) < 0.0;
                    part.idx.extend(if away { [t[0], t[2], t[1]] } else { [t[0], t[1], t[2]] });
                }
            }
        }
        let mut prims = Vec::new();
        for (material, p) in parts.into_iter().filter(|(_, p)| !p.idx.is_empty()) {
            let v = &p.v;
            let mut at = json!({
                "POSITION": self.floats(&v.iter().map(|v| v.pos).collect::<Vec<_>>()),
                "NORMAL": self.floats(&v.iter().map(|v| if dot(v.nrm, v.nrm) > 1e-6 { crate::math::unit(v.nrm) } else { [0.0, 1.0, 0.0] }).collect::<Vec<_>>()),
                "TEXCOORD_0": self.floats(&v.iter().map(|v| v.uv).collect::<Vec<_>>()),
            });
            if p.masked {
                at["TEXCOORD_1"] = json!(self.floats(&v.iter().map(|v| v.uv2).collect::<Vec<_>>()));
            }
            if colored {
                // 0x80 is full brightness, more is brighter. The PS2 multiplies screen values, glTF linear ones
                let c: Vec<[f32; 4]> = v
                    .iter()
                    .map(|v| {
                        let k = |i: usize| (v.color[i] as f32 / 128.0).powf(2.2);
                        [k(0), k(1), k(2), (v.color[3] as f32 / 128.0).min(1.0)]
                    })
                    .collect();
                let a = self.floats(&c);
                at["COLOR_0"] = json!(a);
            }
            if skinned {
                // glTF wants bone 0 where the weight is 0, and weights that add up to 1
                let w: Vec<[f32; 4]> = v
                    .iter()
                    .map(|v| {
                        let s: f32 = v.weights.iter().sum();
                        if s > 0.0 { v.weights.map(|w| w / s) } else { [1.0, 0.0, 0.0, 0.0] }
                    })
                    .collect();
                let j: Vec<u8> = v
                    .iter()
                    .flat_map(|v| std::array::from_fn::<u8, 4, _>(|k| if v.weights[k] > 0.0 { v.bones[k] } else { 0 }))
                    .collect();
                at["JOINTS_0"] = json!(self.accessor(&j, 5121, v.len(), "VEC4"));
                at["WEIGHTS_0"] = json!(self.floats(&w));
            }
            let i: Vec<u8> = p.idx.iter().flat_map(|i| i.to_le_bytes()).collect();
            let i = self.accessor(&i, 5125, p.idx.len(), "SCALAR");
            prims.push(json!({"attributes": at, "indices": i, "material": material}));
        }
        if prims.is_empty() {
            return Ok((None, missing));
        }
        self.meshes.push(json!({"name": name, "primitives": prims}));
        Ok((Some(self.meshes.len() - 1), missing))
    }

    /// A polygon whose texture is a film: a node for each frame, of which one shows at a time.
    pub fn film(&mut self, name: &str, p: &Polygon, pics: &HashMap<u32, Picture>) -> Result<Vec<usize>> {
        let [count, start, short, long] = p.flip.map(usize::from);
        // the game rolls dice for what the file leaves open; here equal every time
        let dice = (self.nodes.len() as u32).wrapping_mul(0x9e3779b9) as usize >> 8;
        let start = if start < count { start } else { dice % count };
        let time = (short + dice / 64 % (long.saturating_sub(short) + 1)).clamp(1, 9);
        let mut nodes = Vec::new();
        for k in 0..count {
            let frame = Polygon { texture: p.texture + k as u32, ..p.clone() };
            if let Some(mesh) = self.mesh(name, &[&frame], pics, true)?.0 {
                let shown = (k + count - start) % count;
                let size = [(shown == 0) as u8; 3];
                let node = self.node(
                    json!({"name": format!("{name}_{k}"), "mesh": mesh, "scale": size, "extras": {"film": true}}),
                );
                self.films.entry((count, time)).or_default().push((node, shown));
                nodes.push(node);
            }
        }
        Ok(nodes)
    }

    /// The clips of the films, and of the textures that move (for programs that know KHR_animation_pointer).
    fn still_to_play(&mut self) {
        for ((count, time), nodes) in std::mem::take(&mut self.films) {
            let input = self.floats(&(0..=count).map(|f| [(f * time) as f32 / 60.0]).collect::<Vec<_>>());
            let samplers: Vec<Value> = (0..count)
                .map(|shown| {
                    let on =
                        self.floats(&(0..=count).map(|f| [(f % count == shown) as u8 as f32; 3]).collect::<Vec<_>>());
                    json!({"input": input, "output": on, "interpolation": "STEP"})
                })
                .collect();
            let channels: Vec<Value> = nodes
                .iter()
                .map(|(node, shown)| json!({"sampler": shown, "target": {"node": node, "path": "scale"}}))
                .collect();
            self.animations
                .push(json!({"name": format!("film_{count}_{time}"), "samplers": samplers, "channels": channels}));
        }
        let mut moving: BTreeMap<String, ([f32; 2], Vec<usize>)> = BTreeMap::new();
        for (i, m) in self.materials.iter().enumerate() {
            if let Some(s) = m["extras"]["scroll"].as_array() {
                let s = [0, 1].map(|k| s[k].as_f64().unwrap_or(0.0) as f32);
                moving.entry(format!("scroll_{}_{}", s[0], s[1])).or_insert((s, Vec::new())).1.push(i);
            }
        }
        for (name, (speed, materials)) in moving {
            let (time, turns) = round(speed);
            let (input, output) = (self.floats(&[[0.0], [time]]), self.floats(&[[0.0, 0.0], turns]));
            let channels: Vec<Value> = materials.iter().map(|m| json!({"sampler": 0, "target": {"path": "pointer", "extensions": {"KHR_animation_pointer":
                {"pointer": format!("/materials/{m}/pbrMetallicRoughness/baseColorTexture/extensions/KHR_texture_transform/offset")}}}})).collect();
            self.animations
                .push(json!({"name": name, "samplers": [{"input": input, "output": output}], "channels": channels}));
        }
    }

    pub fn node(&mut self, n: Value) -> usize {
        self.nodes.push(n);
        self.nodes.len() - 1
    }

    /// The skeleton under a root node that turns millimetres to metres. Returns (root, skin, first bone's node).
    pub fn skeleton(&mut self, bones: &[Bone]) -> (usize, usize, usize) {
        let (tops, skin, first) = self.joints(bones);
        let root = self.node(json!({"name": "root", "scale": [SCALE, SCALE, SCALE], "children": tops}));
        self.roots.push(root);
        self.skins[skin]["skeleton"] = json!(root);
        (root, skin, first)
    }

    /// The bones' nodes, for the caller to hang somewhere. Returns (the topmost, skin, first bone's node).
    pub fn joints(&mut self, bones: &[Bone]) -> (Vec<usize>, usize, usize) {
        let first = self.nodes.len();
        let mut kids: Vec<Vec<usize>> = vec![Vec::new(); bones.len()];
        let mut tops = Vec::new();
        for (i, b) in bones.iter().enumerate() {
            match b.parent {
                Some(p) => kids[p].push(first + i),
                None => tops.push(first + i),
            }
        }
        for (i, b) in bones.iter().enumerate() {
            let mut n = json!({"name": format!("bone_{i:03}"), "translation": b.t, "rotation": quat(b.matrix())});
            if b.size != [1.0; 3] {
                n["scale"] = json!(b.size);
            }
            if !kids[i].is_empty() {
                n["children"] = json!(kids[i]);
            }
            self.nodes.push(n);
        }
        let ibm: Vec<[f32; 16]> = skeleton::world(bones).iter().map(inv).collect();
        let ibm = self.floats(&ibm);
        self.skins
            .push(json!({"joints": (first..first + bones.len()).collect::<Vec<_>>(), "inverseBindMatrices": ibm}));
        (tops, self.skins.len() - 1, first)
    }

    pub fn finish(mut self) -> Result<Vec<u8>> {
        self.still_to_play();
        self.bin.resize(self.bin.len().next_multiple_of(4), 0);
        let mut doc = json!({
            "asset": {"version": "2.0", "generator": "ok_tekken5_converter"}, "scene": 0, "scenes": [{"nodes": self.roots}],
            "buffers": [{"byteLength": self.bin.len()}],
        });
        let mut used = Vec::new();
        if self.materials.iter().any(|m| m.get("extensions").is_some()) {
            used.push("KHR_materials_unlit");
        }
        if self.materials.iter().any(|m| m["extras"]["scroll"].is_array()) {
            used.extend(["KHR_texture_transform", "KHR_animation_pointer"]);
        }
        if !used.is_empty() {
            doc["extensionsUsed"] = json!(used);
        }
        for (k, v) in [
            ("nodes", self.nodes),
            ("bufferViews", self.views),
            ("accessors", self.accessors),
            ("meshes", self.meshes),
            ("materials", self.materials),
            ("textures", self.textures),
            ("images", self.images),
            ("skins", self.skins),
            ("animations", self.animations),
        ] {
            if !v.is_empty() {
                doc[k] = json!(v);
            }
        }
        if doc.get("textures").is_some() {
            let s = |s: u32, t: u32| json!({"magFilter": 9729, "minFilter": 9987, "wrapS": s, "wrapT": t});
            doc["samplers"] = json!([s(10497, 10497), s(33071, 10497), s(10497, 33071), s(33071, 33071)]);
        }
        let mut js = serde_json::to_vec(&doc)?;
        js.resize(js.len().next_multiple_of(4), b' ');
        let total = 12 + 8 + js.len() + 8 + self.bin.len();
        let mut out = Vec::with_capacity(total);
        out.extend(b"glTF");
        for v in [2, total as u32, js.len() as u32, 0x4E4F534A] {
            out.extend(v.to_le_bytes());
        }
        out.extend(js);
        out.extend((self.bin.len() as u32).to_le_bytes());
        out.extend(b"BIN\0");
        out.extend(self.bin);
        Ok(out)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn uvs_count_in_powers_of_two() {
        let pic = Picture { id: Some(1), width: 128, height: 192, rgba: vec![255; 128 * 192 * 4] };
        let p = Polygon { texture: 1, clamp: 5, ..Default::default() };
        let m = Glb::default().material(&p, None, None, &HashMap::from([(1, pic)]), true).unwrap().unwrap();
        assert_eq!((m.scale, m.offset), ([1.0, 256.0 / 192.0], [0.0, 0.0]));
    }

    #[test]
    fn a_film_shows_one_frame_at_a_time() {
        let pic = |id| (id, Picture { id: Some(id), width: 8, height: 8, rgba: vec![id as u8; 256] });
        let v = |x: f32, y: f32| Vertex { pos: [x, y, 0.0], ..Default::default() };
        let p = Polygon {
            texture: 5,
            flip: [3, 1, 2, 2],
            strips: vec![vec![v(0.0, 0.0), v(1.0, 0.0), v(0.0, 1.0)]],
            ..Default::default()
        };
        let mut g = Glb::default();
        let nodes = g.film("fire", &p, &HashMap::from([pic(5), pic(6), pic(7)])).unwrap();
        assert_eq!(nodes.iter().map(|&n| g.nodes[n]["scale"][0].as_u64().unwrap()).collect::<Vec<_>>(), [0, 1, 0]);
        assert_eq!(g.films[&(3, 2)], [(0, 2), (1, 0), (2, 1)]);
        assert_eq!((round([0.0, -0.25]), round([0.5, 0.75])), ((4.0, [0.0, -1.0]), (4.0, [2.0, 3.0])));
    }
}
