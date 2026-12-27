import * as THREE from 'three';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';
import { GLTFLoader } from 'three/addons/loaders/GLTFLoader.js';

const $ = (id) => document.getElementById(id);
const el = (tag, props = {}, ...kids) => { const e = Object.assign(document.createElement(tag), props); e.append(...kids); return e; };
const time = (s) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, '0')}`;
const note = (t = '') => { $('note').textContent = t; };

const M = await fetch('manifest.json').then((r) => r.json());
const KINDS = { characters: 'Fighters', arenas: 'Arenas', music: 'Music', sounds: 'Voices and sounds', movies: 'Movies', textures: 'Textures', arcade: 'Arcade games', devil: 'Devil Within' };

// ---------------------------------------------------------------- 3D
const renderer = new THREE.WebGLRenderer({ canvas: $('stage'), antialias: true });
const scene = new THREE.Scene();
scene.background = new THREE.Color('#74828f');
const camera = new THREE.PerspectiveCamera(40, 1, 0.05, 6000);
const orbit = new OrbitControls(camera, $('stage'));
scene.add(new THREE.HemisphereLight('#ffffff', '#8a8f98', 2.2));
const sun = new THREE.DirectionalLight('#ffffff', 2);
sun.position.set(2, 4, 3);
scene.add(sun);
const grid = new THREE.GridHelper(10, 10, '#4c5965', '#62707d');
scene.add(grid);
const loader = new GLTFLoader();

let model = null, mixer = null, action = null, follow = null, drive = null, loading = 0;
const worn = new Map();
const timer = new THREE.Timer();
const state = { playing: true, speed: 1, follow: true };
window.viewer = { renderer, scene, camera, orbit, state, get model() { return model; }, get action() { return action; } }; // for the console

/** Reflections as the PS2 draws them: a picture of a mirror ball, looked up by the normal as the camera sees it, or, for
 *  floors and walls, by the way the view bounces off.
 *  The alpha of the surface's own picture says how shiny it is there; the sum runs in screen values. */
function shine(m, ball) {
  m.onBeforeCompile = (sh) => {
    if (ball) sh.uniforms.ball = { value: ball };
    let uv = 'normalize(vNormal).xy * vec2(0.49, -0.49) + 0.5';
    if (m.userData.reflect) {
      const own = '#include <common>\nvarying vec3 ballNormal, ballView;';
      sh.vertexShader = sh.vertexShader.replace('#include <common>', own)
        .replace('#include <project_vertex>', '#include <project_vertex>\nballNormal = normalMatrix * normal; ballView = mvPosition.xyz;');
      sh.fragmentShader = sh.fragmentShader.replace('#include <common>', `${own}
        vec2 ballUv() { vec3 r = reflect(normalize(ballView), normalize(ballNormal)); r.z += 1.0; return r.xy / max(length(r), 0.001) * vec2(0.49, -0.49) + 0.5; }`);
      uv = 'ballUv()';
    }
    sh.fragmentShader = sh.fragmentShader
      .replace('#include <common>', `#include <common>\n${ball ? 'uniform sampler2D ball;' : ''}`)
      .replace('#include <map_fragment>', ball ? `#include <map_fragment>
        vec3 own = pow(diffuseColor.rgb, vec3(1.0 / 2.2)) + pow(texture2D(ball, ${uv}).rgb, vec3(1.0 / 2.2)) * sampledDiffuseColor.a;
        diffuseColor.rgb = pow(own, vec3(2.2));` : `diffuseColor *= texture2D(map, ${uv});`);
  };
  m.customProgramCacheKey = () => `${ball ? 'mirror' : 'ball'}${m.userData.reflect}`;
  m.needsUpdate = true;
}

/** A second pass, which shows as far as the alpha of the surface under it says. That one may move, too. */
function masked(m, mask) {
  m.userData.maskOffset = new THREE.Vector2();
  m.onBeforeCompile = (sh) => {
    sh.uniforms.mask = { value: mask };
    sh.uniforms.maskOffset = { value: m.userData.maskOffset };
    sh.vertexShader = sh.vertexShader.replace('#include <common>', '#include <common>\nattribute vec2 uv1; varying vec2 maskUv;')
      .replace('#include <project_vertex>', '#include <project_vertex>\nmaskUv = uv1;');
    sh.fragmentShader = sh.fragmentShader.replace('#include <common>', '#include <common>\nuniform sampler2D mask; uniform vec2 maskOffset; varying vec2 maskUv;')
      .replace('#include <map_fragment>', '#include <map_fragment>\ndiffuseColor.a = opacity * texture2D(mask, maskUv + maskOffset).a;');
  };
  m.customProgramCacheKey = () => 'mask';
  m.needsUpdate = true;
}

async function finish(g) {
  const root = g.scene;
  let order = 0;
  const shiny = new Map(), second = new Set();
  root.traverse((o) => {
    if (!o.isMesh) return;
    o.frustumCulled = !o.isSkinnedMesh;
    o.renderOrder = order++; // the game draws see-through surfaces in file order
    for (const m of [o.material].flat()) {
      if (m.userData.blend === 'additive') { m.blending = THREE.AdditiveBlending; m.transparent = true; }
      if (m.transparent) m.depthWrite = false;
      if (m.map) m.map.anisotropy = 8;
      if (m.userData.mirror !== undefined || m.userData.ball) shiny.set(m, m.userData.mirror);
      if (m.userData.mask !== undefined) second.add(m);
    }
  });
  await Promise.all([...shiny].map(async ([m, i]) => {
    const ball = i === undefined ? null : await g.parser.getDependency('texture', i);
    if (ball) { ball.colorSpace = THREE.SRGBColorSpace; ball.needsUpdate = true; m.userData.texture = ball; }
    shine(m, ball);
  }));
  await Promise.all([...second].map(async (m) => {
    m.userData.texture = await g.parser.getDependency('texture', m.userData.mask);
    masked(m, m.userData.texture);
  }));
}

function free(root) {
  root?.removeFromParent();
  root?.traverse((o) => {
    if (!o.isMesh) return;
    o.geometry.dispose();
    for (const m of [o.material].flat()) { m.map?.dispose(); m.userData.texture?.dispose(); m.dispose(); }
  });
}

function clear() {
  loading++;
  mixer?.stopAllAction();
  free(model);
  worn.forEach((w) => w.meshes.forEach(free));
  worn.clear();
  model = mixer = action = follow = drive = null;
  scene.fog = null;
  scene.background.set('#74828f');
}

/** Loads a file unless another was chosen meanwhile. */
async function load(file) {
  const mine = loading;
  note('Loading…');
  try {
    const g = await loader.loadAsync(file);
    await finish(g);
    if (mine !== loading) { free(g.scene); return null; }
    note();
    return g;
  } catch (e) {
    if (mine === loading) note(`${file} did not load: ${e.message}`);
    return null;
  }
}

function resize() {
  const { clientWidth: w, clientHeight: h } = $('main');
  if (!w || !h) return;
  renderer.setPixelRatio(Math.min(devicePixelRatio, 2));
  renderer.setSize(w, h, false);
  camera.aspect = w / h;
  camera.updateProjectionMatrix();
}
new ResizeObserver(resize).observe($('main'));

const at = new THREE.Vector3(), last = new THREE.Vector3();
renderer.setAnimationLoop(() => {
  const dt = timer.update().getDelta();
  if ($('flat').childNodes.length) return;
  if (mixer && state.playing) mixer.update(dt * state.speed);
  drive?.();
  if (follow) {
    follow.getWorldPosition(at);
    if (state.follow) { const d = at.clone().sub(last); d.y = 0; orbit.target.add(d); camera.position.add(d); }
    last.copy(at);
  }
  if (action && state.playing && $('at')) $('at').value = action.time / action.getClip().duration;
  orbit.update();
  renderer.render(scene, camera);
});

function look(from, to) { camera.position.set(...from); orbit.target.set(...to); orbit.update(); }

// ---------------------------------------------------------------- fighters
async function fighter(c) {
  clear();
  grid.visible = true;
  const panel = $('panel');
  panel.replaceChildren(el('h2', { textContent: c.name }), el('a', { href: c.file, download: '', textContent: 'Download GLB' }));
  const g = await load(c.file);
  if (!g) return;
  model = g.scene;
  scene.add(model);
  follow = model.getObjectByName('bone_000');
  model.updateWorldMatrix(true, true);
  follow?.getWorldPosition(last);
  mixer = new THREE.AnimationMixer(model);
  drive = scroller(model);
  const big = Math.max(1, new THREE.Box3().setFromObject(model).max.y / 2.2); // Devil Within's bosses are up to 10 m tall
  look([last.x + 1.9 * big, 1.5 * big, last.z + 3.8 * big], [last.x, big, last.z]); // fighters face +z

  const items = (M.items ?? []).filter((i) => i.costume === c.costume);
  if (items.length) {
    const chips = el('div', { className: 'chips' });
    for (const i of items) {
      const b = el('button', { textContent: itemName(i), title: i.parts.join('\n') });
      b.ariaPressed = 'false';
      b.onclick = () => wear(i, b);
      chips.append(b);
    }
    panel.append(el('h3', { textContent: 'Customization items' }), chips);
  }
  const play = el('button', { className: 'play', textContent: 'Play' });
  const paint = () => { play.textContent = state.playing ? 'Pause' : 'Play'; };
  play.onclick = () => { state.playing = !state.playing; paint(); };
  const pos = el('input', { type: 'range', id: 'at', min: 0, max: 1, step: 0.001, value: 0, ariaLabel: 'Position in the motion' });
  pos.oninput = () => { state.playing = false; paint(); if (action) { action.time = pos.value * action.getClip().duration; mixer.update(0); } };
  const speed = el('select', { ariaLabel: 'Speed' }, ...[1, 0.5, 0.25, 0.1].map((s) => el('option', { value: s, textContent: `${s}× speed`, selected: s === state.speed })));
  speed.onchange = () => { state.speed = +speed.value; };
  const track = el('input', { type: 'checkbox', checked: state.follow });
  track.onchange = () => { state.follow = track.checked; };
  const rest = el('button', { className: 'play', textContent: 'Rest pose' });
  rest.onclick = () => { mixer.stopAllAction(); action = null; list.querySelector('[aria-current]')?.removeAttribute('aria-current'); };
  const find = el('input', { type: 'search', placeholder: 'Motion number', ariaLabel: 'Find a motion' });
  const list = el('div', { id: 'clips' });
  const byName = new Map(g.animations.map((a) => [a.name, a]));
  for (const [name, frames] of c.clips) {
    const b = el('button', { className: 'row' }, name, el('span', { textContent: `${frames} f` }));
    b.onclick = () => {
      mixer.stopAllAction();
      action = mixer.clipAction(byName.get(name)).reset().play();
      list.querySelector('[aria-current]')?.removeAttribute('aria-current');
      b.setAttribute('aria-current', 'true');
      state.playing = true;
      paint();
      mixer.update(0);
      follow?.getWorldPosition(at);
      orbit.target.x = at.x; orbit.target.z = at.z;
      camera.position.x = at.x + (camera.position.x - last.x); camera.position.z = at.z + (camera.position.z - last.z);
      last.copy(at);
    };
    list.append(b);
  }
  find.oninput = () => { for (const b of list.children) b.hidden = !b.textContent.includes(find.value.trim()); };
  panel.append(el('h3', { textContent: `Motions (${c.clips.length})` }), find, list, el('div', { className: 'bar' }, play, rest, speed), pos,
    el('label', {}, track, 'Camera follows the fighter'));
  paint();
  (list.children[c.clips.findIndex(([name]) => name === c.stance)] || list.children[0])?.click();
}

const PLACE = { h: 'Head', f: 'Face', u: 'Upper body', d: 'Lower body' };
/** "pau1bh": fighter, player 1 / 2 / both costumes, letters: which one, then where it is worn. */
function itemName(i) {
  const m = i.code.match(/^[a-z]{3}\d*([a-z]+)$/);
  const letters = m?.[1] ?? '';
  const where = [...letters].find((l, k) => k > 0 && PLACE[l]);
  return where ? `${PLACE[where]} ${i.code}` : i.code;
}

async function wear(item, button) {
  const on = worn.get(item.file);
  if (on) {
    on.meshes.forEach(free);
    worn.delete(item.file);
  } else {
    worn.set(item.file, { item, meshes: [] });
    const g = await load(item.file);
    const w = worn.get(item.file);
    if (!g || !w || !model) { worn.delete(item.file); return; }
    let skeleton = null;
    model.traverse((o) => { if (o.isSkinnedMesh) skeleton ??= o.skeleton; });
    const meshes = [];
    g.scene.traverse((o) => { if (o.isSkinnedMesh) meshes.push(o); });
    // the item has the fighter's skeleton: hang its meshes on the fighter's own
    for (const m of meshes) { model.add(m); m.bind(skeleton, m.bindMatrix); }
    w.meshes = meshes;
  }
  button.ariaPressed = String(worn.has(item.file));
  const hidden = new Set([...worn.values()].flatMap((w) => w.item.hides).map(THREE.PropertyBinding.sanitizeNodeName));
  const mine = new Set([...worn.values()].flatMap((w) => w.meshes));
  model.traverse((o) => { if (o.isMesh && !mine.has(o)) { const n = o.parent?.isGroup && o.parent !== model ? o.parent.name : o.name; o.visible = !hidden.has(n); } });
}

// ---------------------------------------------------------------- arenas
/** What moves the textures that move. */
function scroller(root) {
  const scrolls = new Set();
  root.traverse((o) => { if (o.isMesh && (o.material.userData.scroll || o.material.userData.maskScroll)) scrolls.add(o.material); });
  return () => {
    for (const { map, userData: { scroll, maskScroll, maskOffset } } of scrolls) {
      if (scroll) map?.offset.set(scroll[0] * mixer.time % 1, scroll[1] * mixer.time % 1);
      if (maskScroll) maskOffset.set(maskScroll[0] * mixer.time % 1, maskScroll[1] * mixer.time % 1);
    }
  };
}

/** Plays all clips of an arena, and what core glTF has no clips for: textures that move, and things that face the camera. */
function animate(g) {
  mixer = new THREE.AnimationMixer(g.scene);
  // not everybody in step
  g.animations.forEach((c, i) => {
    if (!c.tracks.length) return; // KHR_animation_pointer, which three.js skips
    const act = mixer.clipAction(c).play();
    if (c.name.startsWith('person_')) act.time = (i * 0.618 % 1) * c.duration;
  });
  const films = [], aims = [], scroll = scroller(g.scene);
  g.scene.traverse((o) => {
    if (o.userData.film) films.push(o);
    if (o.userData.aim) aims.push(o);
    // beacons and glows
    const { fade, fps } = o.userData;
    if (fade) o.traverse((m) => {
      if (!m.isMesh) return;
      m.material = m.material.clone();
      m.onBeforeRender = () => { m.material.opacity = fade[Math.floor(mixer.time * fps) % fade.length]; };
    });
  });
  const to = new THREE.Vector3(), turn = new THREE.Quaternion();
  drive = () => {
    for (const o of films) o.visible = o.scale.x > 0;
    scroll();
    for (const o of aims) {
      if (o.userData.aim === 'camera') { o.quaternion.copy(o.parent.getWorldQuaternion(turn).invert().multiply(camera.quaternion)); continue; }
      o.parent.worldToLocal(to.copy(camera.position)).sub(o.position);
      o.rotation.set(0, Math.atan2(to.x, to.z), 0);
    }
  };
}

async function arena(a) {
  clear();
  grid.visible = false;
  $('panel').replaceChildren(el('h2', { textContent: a.name }), el('a', { href: a.file, download: '', textContent: 'Download GLB' }));
  look([0, 1.7, 5.5], [0, 1.1, 0]);
  const g = await load(a.file);
  if (!g) return;
  model = g.scene;
  scene.add(model);
  const layers = [];
  model.traverse((o) => { if (/^(layer_|prop_)/.test(o.name)) layers.push(o); });
  $('panel').append(el('h3', { textContent: 'Shown' }));
  const names = { layer_0: 'Sky and far background', layer_1: 'Background', layer_2: 'Surroundings', layer_3: 'Middle ground', layer_4: 'Ground and near' };
  const toggle = (text, nodes) => {
    const c = el('input', { type: 'checkbox', checked: true });
    c.onchange = () => nodes.forEach((n) => { n.visible = c.checked; });
    $('panel').append(el('label', {}, c, text));
  };
  for (const [name, text] of [['rooms', 'Rooms and passages'], ['things', 'Objects'], ['gimmicks', 'Doors, boxes and gold']]) {
    const o = model.getObjectByName(name);
    if (o) toggle(text, [o]);
  }
  if (a.fog) {
    const [r, g, b, near, far] = a.fog;
    const fog = new THREE.Fog(new THREE.Color().setRGB(r, g, b, THREE.SRGBColorSpace), near / 1000, far / 1000);
    const c = el('input', { type: 'checkbox', checked: true });
    const paint = () => {
      scene.fog = c.checked ? fog : null;
      scene.background.copy(c.checked ? fog.color : new THREE.Color('#74828f'));
      model.traverse((o) => { if (o.isMesh) o.material.needsUpdate = true; });
    };
    c.onchange = paint;
    paint();
    $('panel').append(el('label', {}, c, 'Fog'));
  }
  if (a.enemies) $('panel').append(el('p', { textContent: `${a.enemies} enemies come in here. The file has their places, not their models.` }));
  if (model.getObjectByName('rooms')) {
    const box = new THREE.Box3().setFromObject(model), mid = box.getCenter(new THREE.Vector3()), wide = box.getSize(new THREE.Vector3()).length() / 2;
    const whole = () => look([mid.x, mid.y + wide, mid.z + wide], mid.toArray());
    const [x, y, z] = a.start ?? mid.toArray();
    // towards the middle of the piece the player comes in to
    let near = mid;
    for (const o of model.getObjectByName('rooms').children) {
      const b = new THREE.Box3().setFromObject(o);
      if (b.containsPoint(new THREE.Vector3(x, y + 1, z))) near = b.getCenter(new THREE.Vector3());
    }
    const inside = () => { const d = new THREE.Vector3(near.x - x, 0, near.z - z).setLength(3); look([x, y + 1.7, z], [x + d.x, y + 1.5, z + d.z]); };
    const button = (textContent, onclick) => el('button', { className: 'play', textContent, onclick });
    $('panel').append(el('div', { className: 'bar' }, button('From the entrance', inside), button('From above', whole)));
    inside();
  }
  layers.filter((l) => names[l.name]).forEach((l) => toggle(names[l.name], [l]));
  const props = layers.filter((l) => l.name.startsWith('prop_'));
  if (props.length) toggle(`Props (${props.length})`, props);
  if (a.crowd) toggle(`Crowd (${a.crowd})`, [model.getObjectByName('crowd')]);
  animate(g);
  if (a.parts) {
    const b = el('button', { className: 'play', textContent: `Show the ${a.loose} loose parts` });
    b.onclick = () => parts(a);
    $('panel').append(el('h3', { textContent: 'Loose parts' }),
      el('p', { textContent: 'Debris and other things that the game puts in place while it runs.' }), b);
  }
}

/** The loose parts all stand at the origin: lays them out in rows. */
async function parts(a) {
  clear();
  grid.visible = true;
  $('panel').replaceChildren(el('h2', { textContent: `${a.name}: loose parts` }), el('a', { href: a.parts, download: '', textContent: 'Download GLB' }));
  if (a.file !== a.parts) {
    const back = el('button', { className: 'play', textContent: 'Back to the arena' });
    back.onclick = () => arena(a);
    $('panel').append(el('p', {}, back));
  }
  const g = await load(a.parts);
  if (!g) return;
  model = g.scene;
  scene.add(model);
  model.updateWorldMatrix(true, true);
  const nodes = [...(model.getObjectByName('arena')?.children ?? [])];
  const box = new THREE.Box3(), size = new THREE.Vector3(), mid = new THREE.Vector3();
  let x = 0, z = 0, deep = 0, far = 0;
  for (const n of nodes) {
    // pieces of the space station are kilometres wide: nothing is shown larger than 8 m
    const k = Math.min(1, 8 / Math.max(...box.setFromObject(n).getSize(size)));
    n.scale.setScalar(k); n.updateWorldMatrix(true, true);
    box.setFromObject(n).getSize(size); box.getCenter(mid);
    if (x + size.x > 30 && x > 0) { x = 0; z -= deep + 1; deep = 0; }
    n.position.x += (x + size.x / 2 - mid.x) * 1000; n.position.y -= box.min.y * 1000; n.position.z += (z - size.z / 2 - mid.z) * 1000;
    x += size.x + 0.6; deep = Math.max(deep, size.z); far = Math.max(far, x);
  }
  animate(g);
  look([far / 2, 1 + far * 0.45, 2 + far * 0.6], [far / 2, 0, z / 2]);
}

// ---------------------------------------------------------------- sound, movies, pictures
function flat(title, ...kids) { clear(); note(); $('flat').replaceChildren(el('h2', { textContent: title }), ...kids); }

const sound = (file, extra = {}) => el('audio', { controls: true, preload: 'none', src: file, ...extra });

function music(m) {
  const a = sound(m.file, { autoplay: true });
  const kids = [a];
  if (m.loop !== undefined) {
    const c = el('input', { type: 'checkbox', checked: true });
    a.onended = () => { if (c.checked) { a.currentTime = m.loop; a.play(); } };
    const p = el('label', {}, c, ` Repeat from ${time(m.loop)}, as in the game`);
    p.style.color = '#fff';
    kids.push(p);
  }
  flat(`${m.kind ? `${m.kind}: ` : ''}${m.name.replaceAll('_', ' ')}`, ...kids);
}

const sounds = (s) => flat(`${s.name}: ${s.kind.toLowerCase()}`, el('ul', { className: 'sounds' }, ...s.files.map((f, i) =>
  el('li', {}, String(i + 1).padStart(2, '0'), sound(f.file), `${f.seconds.toFixed(1)} s`))));

const movie = (m) => flat(m.name, el('video', { controls: true, autoplay: true, src: m.file }));

const textures = (t) => flat(`${t.name}: ${t.files.length} pictures`, el('div', { className: 'pics' }, ...t.files.map((f) =>
  el('a', { href: f.file, target: '_blank' }, el('img', { src: f.file, loading: 'lazy', alt: '' }), `${f.width} × ${f.height}`))));

// ---------------------------------------------------------------- lists
const OPEN = { characters: fighter, arenas: arena, music, sounds, movies: movie, textures, arcade: (a) => (a.file.endsWith('.mp4') ? movie : music)(a),
  devil: (r) => (r.clips ? fighter : r.parts ? parts : r.kind === 'Sounds' ? sounds : r.files ? textures : r.file.endsWith('.glb') ? arena : music)(r) };
const SIDE = {
  music: (m) => [m.name.replaceAll('_', ' '), time(m.seconds)], movies: (m) => [m.name, time(m.seconds)],
  arcade: (a) => [a.name, a.seconds ? time(a.seconds) : 'movie'],
  sounds: (s) => [s.name, s.files.length], textures: (t) => [t.name, t.files.length], arenas: (a) => [a.name, ''], characters: (c) => [c.name, `${c.clips.length} motions`],
  devil: (r) => [r.name.replaceAll('_', ' '), r.clips ? `${r.clips.length} motions` : r.seconds ? time(r.seconds) : r.files?.length ?? r.loose ?? ''],
};
let kind = null;

function open(k, i) {
  if (!M[k]?.length) k = Object.keys(KINDS).find((q) => M[q]?.length);
  if (!k) { note('Nothing is converted yet. Run: t5_convert convert <disc> <folder>'); return; }
  i = Math.min(Math.max(i | 0, 0), M[k].length - 1);
  history.replaceState(null, '', `#${k}/${i}`);
  if (k !== kind) lists(k);
  $('list').querySelector('[aria-current]')?.removeAttribute('aria-current');
  const b = $('list').querySelector(`[data-i="${i}"]`);
  b?.setAttribute('aria-current', 'true');
  b?.scrollIntoView({ block: 'nearest' });
  const solid = M[k][i].file?.endsWith('.glb');
  document.body.classList.toggle('wide', !solid);
  if (solid) $('flat').replaceChildren();
  OPEN[k](M[k][i]);
}

function lists(k) {
  kind = k;
  for (const b of $('kinds').children) b.toggleAttribute('aria-current', b.dataset.k === k);
  $('find').value = '';
  const out = [];
  let group = null, roster = null;
  M[k].forEach((r, i) => {
    let b;
    if (k === 'characters' && r.portrait && r.name.endsWith(' 1')) {
      if (!roster) out.push(roster = el('div', { className: 'roster' }));
      b = el('button', {}, el('img', { src: r.portrait, alt: '', loading: 'lazy' }), el('b', { textContent: r.name.slice(0, -2) }));
      roster.append(b);
    } else {
      if (k !== 'characters' && r.kind && r.kind !== group) { group = r.kind; out.push(el('h2', { textContent: group })); }
      const [name, info] = SIDE[k](r);
      out.push(b = el('button', { className: 'row' }, name, el('span', { textContent: info })));
    }
    b.dataset.i = i;
    b.dataset.text = `${r.name} ${r.kind ?? ''}`.toLowerCase();
    b.onclick = () => open(k, i);
  });
  if (roster) { out.splice(out.indexOf(roster), 1); out.unshift(roster, el('h2', { textContent: 'Other costumes' })); }
  $('list').replaceChildren(...out);
}

$('find').oninput = () => {
  const q = $('find').value.trim().toLowerCase();
  for (const b of $('list').querySelectorAll('[data-i]')) b.hidden = !b.dataset.text.includes(q);
};
for (const [k, name] of Object.entries(KINDS)) {
  if (!M[k]?.length) continue;
  const b = el('button', { textContent: name, onclick: () => open(k, 0) });
  b.dataset.k = k;
  $('kinds').append(b);
}
const go = () => { const [k, i] = location.hash.slice(1).split('/'); open(k || 'characters', +i); };
addEventListener('hashchange', go);
resize();
go();
